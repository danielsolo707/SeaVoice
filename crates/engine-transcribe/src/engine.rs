//! Pure-Rust in-process `transcribe.cpp` Speech & Silero VAD v6.2 Engine (zero Python!).
//! Mirrors Hex's `gguf_session.rs` and `speech_detector.rs`:
//! - Strict single-active-model discipline (loading a new model drops the previous Session/Model immediately)
//! - Silero VAD v6.2 GGUF (`MIN_SPEECH_MS = 160`, `THRESHOLD = 0.4`, digital silence gate `1e-4`)
//! - Exact Hex vocabulary injection (`ParakeetVocabulary` bias for Parakeet, `prompt` for Whisper/Qwen3-ASR)
//! - Exact Hex code-switching fix (omits forced `zh` language hint on Qwen3-ASR)
//! - Trailing subtitle-credit & silence-phrase stripping

use crate::catalog::{find_catalog_model, resolve_model_path, resolve_silero_vad_path};
use crate::found_and_custom::find_custom_model;
use crate::subtitle_credits::{is_silence_phrase, strip_trailing_credits};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::Instant;
use transcribe_cpp::{
    devices, Backend, CancelToken, DeviceType, Model, ModelOptions, RunExtension, RunOptions,
    Session, SessionOptions, VadOptions, VadSession,
};

const DIGITAL_SILENCE_PEAK: f32 = 1.0e-4;
const SILERO_MIN_SPEECH_MS: i32 = 160;
const SILERO_THRESHOLD: f64 = 0.4;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStatus {
    pub loaded: bool,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub architecture: Option<String>,
    pub backend: String,
    pub device_name: String,
    pub is_gpu: bool,
    pub vad_loaded: bool,
    pub last_error: Option<String>,
    pub load_ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TranscribeOutput {
    pub text: String,
    pub language: String,
    pub model_id: String,
    pub backend: String,
    pub elapsed_ms: u64,
    pub vad_filtered: bool,
}

pub fn is_vulkan_compiled() -> bool {
    cfg!(feature = "vulkan")
}

pub fn available_devices() -> Vec<String> {
    let _ = transcribe_cpp::init_backends_default();
    devices()
        .into_iter()
        .map(|d| format!("{} ({:?})", d.name, d.device_type))
        .collect()
}

fn optimal_session_options(device_type: DeviceType) -> SessionOptions {
    match device_type {
        DeviceType::Gpu | DeviceType::Igpu => SessionOptions {
            n_threads: 1, // Hex optimization: avoid spin-waiting CPU workers stalling GPU decoder
            ..Default::default()
        },
        _ => {
            let cores = std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4);
            SessionOptions {
                n_threads: cores.clamp(2, 8) as i32,
                ..Default::default()
            }
        }
    }
}

/// Pure-Rust Silero VAD v6.2 GGUF Engine (`silero-vad-v6.2-F32.gguf`).
#[derive(Default)]
pub struct SileroVadEngine {
    session: Mutex<Option<VadSession>>,
}

impl SileroVadEngine {
    pub fn is_loaded(&self) -> bool {
        self.session.lock().is_some()
    }

    pub fn unload(&self) {
        *self.session.lock() = None;
    }

    pub fn ensure_loaded(&self, data_dir: &Path) -> Result<bool, String> {
        {
            if self.session.lock().is_some() {
                return Ok(true);
            }
        }
        let Some(path) = resolve_silero_vad_path(data_dir) else {
            return Ok(false);
        };
        let opts = ModelOptions {
            backend: Backend::Cpu, // Silero VAD is tiny (1.2 MB) — CPU is sub-millisecond & saves VRAM!
            ..Default::default()
        };
        let model = Model::load_with(&path, &opts)
            .map_err(|e| format!("Failed to load Silero VAD GGUF: {e}"))?;
        let vad_sess = model
            .vad_session()
            .map_err(|e| format!("Failed to open Silero VAD session: {e}"))?;
        *self.session.lock() = Some(vad_sess);
        Ok(true)
    }

    /// Returns `true` if `pcm` (16 kHz mono f32) contains speech, `false` if silence/music/noise.
    /// Fails open (`true`) if VAD model isn't loaded yet.
    pub fn contains_speech(&self, pcm: &[f32]) -> bool {
        if pcm.is_empty() || pcm.iter().all(|s| s.abs() < DIGITAL_SILENCE_PEAK) {
            return false;
        }
        let mut guard = self.session.lock();
        let Some(sess) = guard.as_mut() else {
            return true;
        };
        let opts = VadOptions {
            threshold: SILERO_THRESHOLD,
            min_speech_ms: SILERO_MIN_SPEECH_MS,
            speech_pad_ms: 80,
            ..Default::default()
        };
        match sess.run(pcm, &opts) {
            Ok(res) => !res.segments.is_empty(),
            Err(e) => {
                tracing::debug!("Silero VAD run error: {e}");
                true
            }
        }
    }
}

struct LoadedModel {
    id: String,
    name: String,
    architecture: String,
    backend: String,
    device_name: String,
    is_gpu: bool,
    session: Session,
    model: Model,
    load_ms: u64,
    accepts_hint: bool,
    supports_vocab_bias: bool,
    supports_prompt: bool,
}

/// Pure-Rust in-process `transcribe.cpp` ASR Engine (single active model at a time).
pub struct TranscribeEngine {
    loaded: Mutex<Option<LoadedModel>>,
    last_error: Mutex<Option<String>>,
    vad: SileroVadEngine,
}

impl Default for TranscribeEngine {
    fn default() -> Self {
        let _ = transcribe_cpp::init_backends_default();
        Self {
            loaded: Mutex::new(None),
            last_error: Mutex::new(None),
            vad: SileroVadEngine::default(),
        }
    }
}

impl TranscribeEngine {
    pub fn status(&self) -> EngineStatus {
        let guard = self.loaded.lock();
        let last_err = self.last_error.lock().clone();
        match guard.as_ref() {
            Some(m) => EngineStatus {
                loaded: true,
                model_id: Some(m.id.clone()),
                model_name: Some(m.name.clone()),
                architecture: Some(m.architecture.clone()),
                backend: m.backend.clone(),
                device_name: m.device_name.clone(),
                is_gpu: m.is_gpu,
                vad_loaded: self.vad.is_loaded(),
                last_error: last_err,
                load_ms: Some(m.load_ms),
            },
            None => {
                let first_dev = devices().into_iter().next();
                let is_gpu = first_dev
                    .as_ref()
                    .map(|d| matches!(d.device_type, DeviceType::Gpu | DeviceType::Igpu))
                    .unwrap_or(false);
                EngineStatus {
                    loaded: false,
                    model_id: None,
                    model_name: None,
                    architecture: None,
                    backend: if is_gpu { "vulkan" } else { "cpu" }.into(),
                    device_name: first_dev
                        .map(|d| d.name)
                        .unwrap_or_else(|| "CPU (native transcribe.cpp)".into()),
                    is_gpu,
                    vad_loaded: self.vad.is_loaded(),
                    last_error: last_err,
                    load_ms: None,
                }
            }
        }
    }

    pub fn ensure_vad(&self, data_dir: &Path) -> Result<bool, String> {
        self.vad.ensure_loaded(data_dir)
    }

    /// Lightweight Silero VAD v6.2 pre-gate (`true` when speech is present or VAD is unloaded).
    pub fn contains_speech(&self, pcm: &[f32]) -> bool {
        self.vad.contains_speech(pcm)
    }

    pub fn unload(&self) -> Option<String> {
        let prev = self.loaded.lock().take().map(|m| m.id);
        prev
    }

    pub fn load_model(&self, data_dir: &Path, model_id: &str) -> Result<EngineStatus, String> {
        let _ = transcribe_cpp::init_backends_default();

        // Already loaded?
        if let Some(cur) = self.loaded.lock().as_ref() {
            if cur.id == model_id {
                return Ok(self.status());
            }
        }

        // Resolve either a pinned Hex catalog model OR a custom imported model
        let (path, display_name, accepts_hint): (PathBuf, String, bool) =
            if let Some(spec) = find_catalog_model(model_id) {
                let Some((p, _src)) = resolve_model_path(data_dir, model_id) else {
                    let msg = format!(
                        "Model '{}' is not downloaded yet. Click Download in Speech model picker first.",
                        spec.name
                    );
                    *self.last_error.lock() = Some(msg.clone());
                    return Err(msg);
                };
                (p, spec.name.to_string(), spec.accepts_language_hint)
            } else if let Some(cm) = find_custom_model(data_dir, model_id) {
                (PathBuf::from(&cm.local_path), cm.name, true)
            } else {
                let msg = format!("Unknown speech model id '{model_id}'");
                *self.last_error.lock() = Some(msg.clone());
                return Err(msg);
            };

        // Drop previous model FIRST to guarantee zero memory stacking/leaks!
        *self.loaded.lock() = None;

        let t0 = Instant::now();
        let mopts = ModelOptions {
            backend: Backend::Auto,
            ..Default::default()
        };
        let model = Model::load_with(&path, &mopts).map_err(|e| {
            let msg = format!("transcribe.cpp failed to load '{display_name}': {e}");
            *self.last_error.lock() = Some(msg.clone());
            msg
        })?;
        let dev = model.device().ok();
        let dev_type = dev.as_ref().map(|d| d.device_type).unwrap_or(DeviceType::Cpu);
        let dev_name = dev
            .as_ref()
            .map(|d| d.name.clone())
            .unwrap_or_else(|| "CPU".into());
        let is_gpu = matches!(dev_type, DeviceType::Gpu | DeviceType::Igpu);
        let backend_name = model.backend();
        let arch = model.arch();

        let sopts = optimal_session_options(dev_type);
        let mut session = model.session_with(&sopts).map_err(|e| {
            let msg = format!("Failed to open session for '{display_name}': {e}");
            *self.last_error.lock() = Some(msg.clone());
            msg
        })?;

        let supports_vocab_bias = arch == "parakeet"
            && model.accepts_ext(
                transcribe_cpp::ExtSlot::Run,
                transcribe_cpp::sys::TRANSCRIBE_EXT_KIND_PARAKEET_VOCABULARY,
            );
        let supports_prompt = model.supports(transcribe_cpp::Feature::ContextPrompt);

        // Quick 0.5s silence warm-up (no vocabulary — exact Hex #1568 fix!)
        let warm = vec![0.0f32; 8_000];
        let _ = session.run(&warm, &RunOptions::default());

        let load_ms = t0.elapsed().as_millis() as u64;
        *self.loaded.lock() = Some(LoadedModel {
            id: model_id.to_string(),
            name: display_name,
            architecture: arch,
            backend: backend_name,
            device_name: dev_name,
            is_gpu,
            model,
            session,
            load_ms,
            accepts_hint,
            supports_vocab_bias,
            supports_prompt,
        });
        *self.last_error.lock() = None;
        let _ = self.vad.ensure_loaded(data_dir);
        Ok(self.status())
    }

    pub fn transcribe_pcm(
        &self,
        pcm: &[f32],
        language_hint: Option<&str>,
        vocabulary: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<TranscribeOutput, String> {
        // Silero VAD v6.2 gate — drop pure silence/music before calling ASR!
        if !self.vad.contains_speech(pcm) {
            return Ok(TranscribeOutput {
                text: String::new(),
                language: language_hint.unwrap_or("auto").to_string(),
                model_id: self
                    .loaded
                    .lock()
                    .as_ref()
                    .map(|m| m.id.clone())
                    .unwrap_or_default(),
                backend: "silero-vad-v6.2".into(),
                elapsed_ms: 0,
                vad_filtered: true,
            });
        }

        let mut guard = self.loaded.lock();
        let Some(m) = guard.as_mut() else {
            return Err("No speech model loaded in Rust transcribe engine".into());
        };

        let mut opts = RunOptions::default();
        if let Some(raw_lang) = language_hint.map(str::trim).filter(|s| !s.is_empty() && *s != "auto") {
            if m.accepts_hint {
                // Exact Hex fix: omit forced `zh` on Qwen3-ASR to preserve Chinese-English code-switching!
                if !(raw_lang == "zh" && m.architecture == "qwen3_asr") {
                    let mapped = find_catalog_model(&m.id)
                        .and_then(|spec| spec.runtime_language_hint(raw_lang))
                        .unwrap_or(raw_lang);
                    opts.language = Some(mapped.to_string());
                }
            }
        }

        let vocab_terms: Vec<String> = vocabulary
            .split([',', '\n', ';'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .take(64)
            .map(String::from)
            .collect();
        if !vocab_terms.is_empty() {
            if m.supports_vocab_bias {
                opts.vocabulary = vocab_terms;
                opts.family = Some(RunExtension::ParakeetVocabulary(
                    transcribe_cpp::ParakeetVocabularyOptions {
                        boost: Some(1.5),
                        sounds_like: Vec::new(),
                        contextual_terms: Vec::new(),
                    },
                ));
            } else if m.supports_prompt {
                opts.prompt = Some(vocab_terms.join(", "));
            }
        }

        if let Some(tok) = cancel {
            m.session.set_cancel_token(tok);
        } else {
            m.session.clear_cancel_token();
        }

        let t0 = Instant::now();
        let result = m.session.run(pcm, &opts).map_err(|e| {
            let msg = format!("transcribe.cpp error: {e}");
            *self.last_error.lock() = Some(msg.clone());
            msg
        })?;
        let elapsed_ms = t0.elapsed().as_millis() as u64;

        let mut text = result.text.trim().to_string();
        if let Some((cleaned, _)) = strip_trailing_credits(&text) {
            text = cleaned;
        }
        if is_silence_phrase(&text) && pcm.len() < 16_000 * 2 {
            text.clear();
        }

        let detected_lang = result
            .language
            .filter(|s| !s.is_empty())
            .or_else(|| language_hint.filter(|s| *s != "auto" && !s.is_empty()).map(String::from))
            .unwrap_or_else(|| "auto".into());

        // Touch model handle to keep clippy happy about intentional ownership
        let _ = &m.model;

        Ok(TranscribeOutput {
            text,
            language: detected_lang,
            model_id: m.id.clone(),
            backend: m.backend.clone(),
            elapsed_ms,
            vad_filtered: false,
        })
    }
}
