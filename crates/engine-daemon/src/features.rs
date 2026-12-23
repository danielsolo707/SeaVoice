//! Phase 5 Feature Engines:
//! - Persistent atomic settings.json (`pipeline_cfg` + `worker_cfg`)
//! - Continuous diff-throttled Screen OCR polling loop -> live overlay & OBS SSE
//! - 3-Pass / Autofit Dubbing Cue Batch Translator
//! - AI Meeting Chapters & Action Items Summarizer (with offline extractive fallback)
//! - Live Voice Dubbing TTS (OpenAI / ElevenLabs / Local Windows SAPI fallback)

use base64::Engine;
use engine_native_win::{
    capture_screen_region_bmp, run_windows_native_ocr, synthesize_windows_sapi_wav, OcrFrameGate,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::Path;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use std::time::Duration;

use crate::pipeline::PipelineConfig;
use crate::worker_supervisor::WorkerRuntimeConfig;
use crate::{DaemonState, LiveSubtitleLine, TranslateApiReq};

// ── 1. Persistent Settings ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedSettings {
    pub pipeline: PipelineConfig,
    pub worker: WorkerRuntimeConfig,
}

pub fn load_persisted_settings(data_dir: &Path) -> Option<PersistedSettings> {
    let p = data_dir.join("settings.json");
    let raw = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_persisted_settings(state: &DaemonState) {
    let settings = PersistedSettings {
        pipeline: state.pipeline_cfg.lock().clone(),
        worker: state.worker_cfg.lock().clone(),
    };
    let p = state.data_dir.join("settings.json");
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = p.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_string_pretty(&settings) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

// ── 2. Continuous Diff-Throttled Screen OCR Loop ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OcrLoopConfig {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
    pub interval_ms: u64,
    pub source_lang: String,
    pub target_lang: String,
    pub translate: bool,
    pub publish_overlay: bool,
}

pub struct OcrLoopHandle {
    pub config: OcrLoopConfig,
    pub stop_flag: Arc<AtomicBool>,
    pub frames_checked: Arc<std::sync::atomic::AtomicU64>,
    pub hits_emitted: Arc<std::sync::atomic::AtomicU64>,
}

pub fn start_ocr_loop(state: Arc<DaemonState>, cfg: OcrLoopConfig) -> Value {
    stop_ocr_loop(&state);
    let stop_flag = Arc::new(AtomicBool::new(false));
    let frames_checked = Arc::new(std::sync::atomic::AtomicU64::new(0));
    let hits_emitted = Arc::new(std::sync::atomic::AtomicU64::new(0));

    let handle = OcrLoopHandle {
        config: cfg.clone(),
        stop_flag: stop_flag.clone(),
        frames_checked: frames_checked.clone(),
        hits_emitted: hits_emitted.clone(),
    };
    *state.ocr_loop.lock() = Some(handle);

    let interval = Duration::from_millis(cfg.interval_ms.clamp(150, 5000));
    tokio::spawn(async move {
        let mut gate = OcrFrameGate::default();
        let mut last_text = String::new();
        let tmp_img = state.data_dir.join("ocr_loop_frame.bmp");

        while !stop_flag.load(Ordering::Relaxed) {
            frames_checked.fetch_add(1, Ordering::Relaxed);
            let bmp_res = capture_screen_region_bmp(cfg.x, cfg.y, cfg.width, cfg.height);
            if let Ok(bmp) = bmp_res {
                if !bmp.is_empty() && gate.should_run_ocr(&bmp) {
                    if let Some(parent) = tmp_img.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if std::fs::write(&tmp_img, &bmp).is_ok() {
                        let img_clone = tmp_img.clone();
                        let src_lang = cfg.source_lang.clone();
                        let ocr_res = tokio::task::spawn_blocking(move || {
                            let tag = if src_lang.is_empty() || src_lang == "auto" {
                                None
                            } else {
                                Some(src_lang.as_str())
                            };
                            run_windows_native_ocr(&img_clone, tag)
                        })
                        .await;

                        if let Ok(Ok(text)) = ocr_res {
                            let trimmed = text.trim().to_string();
                            if !trimmed.is_empty() && trimmed != last_text {
                                last_text = trimmed.clone();
                                let pipe = state.pipeline_cfg.lock().clone();
                                let translation = if cfg.translate {
                                    let req = TranslateApiReq {
                                        provider_id: pipe.translation_provider_id.clone(),
                                        model: Some(pipe.translation_model.clone()),
                                        base_url: None,
                                        api_key: None,
                                        text: trimmed.clone(),
                                        source_lang: Some(cfg.source_lang.clone()),
                                        target_lang: cfg.target_lang.clone(),
                                        glossary: Some(pipe.vocabulary.clone()),
                                        publish: Some(false),
                                    };
                                    crate::execute_translation(&state, &req)
                                        .await
                                        .unwrap_or_else(|_| trimmed.clone())
                                } else {
                                    trimmed.clone()
                                };

                                hits_emitted.fetch_add(1, Ordering::Relaxed);
                                if cfg.publish_overlay {
                                    state.record_and_broadcast(LiveSubtitleLine {
                                        id: (crate::unix_now() * 1000.0) as u64,
                                        speaker: "ocr".into(),
                                        original: trimmed,
                                        translation,
                                        lang: cfg.source_lang.clone(),
                                        partial: false,
                                    });
                                }
                            }
                        }
                    }
                }
            }
            tokio::time::sleep(interval).await;
        }
    });

    json!({
        "ok": true,
        "running": true,
        "interval_ms": cfg.interval_ms,
    })
}

pub fn stop_ocr_loop(state: &DaemonState) -> bool {
    if let Some(old) = state.ocr_loop.lock().take() {
        old.stop_flag.store(true, Ordering::Relaxed);
        true
    } else {
        false
    }
}

pub fn ocr_loop_status(state: &DaemonState) -> Value {
    let guard = state.ocr_loop.lock();
    match guard.as_ref() {
        Some(h) => json!({
            "running": !h.stop_flag.load(Ordering::Relaxed),
            "config": h.config,
            "frames_checked": h.frames_checked.load(Ordering::Relaxed),
            "hits_emitted": h.hits_emitted.load(Ordering::Relaxed),
        }),
        None => json!({
            "running": false,
            "frames_checked": 0,
            "hits_emitted": 0,
        }),
    }
}

// ── 3. 3-Pass / Autofit Dubbing Cue Batch Translator ──

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DubCueInput {
    pub index: i32,
    pub start_sec: f64,
    pub end_sec: f64,
    pub original_text: String,
}

#[derive(Debug, Clone, Deserialize)]
pub struct DubTranslateCuesReq {
    pub cues: Vec<DubCueInput>,
    pub target_lang: String,
    pub strategy: Option<String>, // "cinematic-3pass" | "autofit" | "fast"
    pub provider_id: Option<String>,
}

pub async fn translate_dub_cues(state: &DaemonState, req: DubTranslateCuesReq) -> Value {
    let pipe = state.pipeline_cfg.lock().clone();
    let provider = req
        .provider_id
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| pipe.translation_provider_id.clone());
    let strategy = req.strategy.unwrap_or_else(|| "cinematic-3pass".into());

    let mut translated_cues = Vec::with_capacity(req.cues.len());
    let mut warnings = Vec::new();

    for cue in req.cues {
        let slot = (cue.end_sec - cue.start_sec).max(0.4);
        let style_hint = match strategy.as_str() {
            "cinematic-3pass" => format!(
                "Translate naturally for cinema dubbing, reflect on tone, and keep spoken duration concise to fit {slot:.1}s (<=1.5x speed)."
            ),
            "autofit" => format!("Keep translation concise to fit within {slot:.1}s spoken duration."),
            _ => "Translate cleanly and directly.".to_string(),
        };
        let glossary = format!("{} | Strategy: {}", pipe.vocabulary, style_hint);
        let tr_req = TranslateApiReq {
            provider_id: provider.clone(),
            model: Some(pipe.translation_model.clone()),
            base_url: None,
            api_key: None,
            text: cue.original_text.clone(),
            source_lang: Some("auto".into()),
            target_lang: req.target_lang.clone(),
            glossary: Some(glossary),
            publish: Some(false),
        };
        let text = match crate::execute_translation(state, &tr_req).await {
            Ok(t) if !t.trim().is_empty() => t,
            Ok(_) => cue.original_text.clone(),
            Err(e) => {
                if warnings.len() < 3 {
                    warnings.push(e);
                }
                cue.original_text.clone()
            }
        };
        translated_cues.push(json!({
            "index": cue.index,
            "translated_text": text,
        }));
    }

    json!({
        "ok": warnings.is_empty(),
        "strategy": strategy,
        "provider_id": provider,
        "cues": translated_cues,
        "warnings": warnings,
    })
}

// ── 4. AI Meeting Chapters & Summary (with Offline Extractive Fallback) ──

pub async fn summarize_meeting_session(state: &DaemonState, session_id: i64) -> Value {
    let entries = {
        let store = state.store.lock();
        match store.get_entries(session_id) {
            Ok(e) => e,
            Err(err) => return json!({ "ok": false, "error": err.to_string() }),
        }
    };
    if entries.is_empty() {
        return json!({
            "ok": false,
            "error": format!("Session #{session_id} has no transcript lines yet"),
        });
    }

    let first_ts = entries.first().map(|e| e.ts).unwrap_or(0.0);
    let transcript_block: String = entries
        .iter()
        .take(60)
        .map(|e| {
            let rel = (e.ts - first_ts).max(0.0);
            format!(
                "[{:02}:{:02}] {}: {} ({})",
                (rel as u64) / 60,
                (rel as u64) % 60,
                e.speaker,
                e.original,
                e.translation
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let pipe = state.pipeline_cfg.lock().clone();
    let tr_req = TranslateApiReq {
        provider_id: pipe.translation_provider_id.clone(),
        model: Some(pipe.translation_model.clone()),
        base_url: None,
        api_key: None,
        text: format!(
            "Summarize this bilingual meeting into a concise title, 2-3 bullet highlights, and action items:\n{transcript_block}"
        ),
        source_lang: Some("auto".into()),
        target_lang: pipe.target_language.clone(),
        glossary: Some("Return concise structured Markdown summary + Action Items.".into()),
        publish: Some(false),
    };

    let (summary, source) = match crate::execute_translation(state, &tr_req).await {
        Ok(ai_sum) if !ai_sum.trim().is_empty() => (ai_sum, "ai-provider"),
        _ => {
            // Deterministic local extractive summary so meetings always get structured chapters offline
            let you_cnt = entries.iter().filter(|e| e.speaker == "you").count();
            let them_cnt = entries.len().saturating_sub(you_cnt);
            let sample: Vec<String> = entries
                .iter()
                .take(4)
                .map(|e| {
                    let line = if !e.translation.is_empty() {
                        &e.translation
                    } else {
                        &e.original
                    };
                    format!("- **{}**: {}", e.speaker, line)
                })
                .collect();
            (
                format!(
                    "### Meeting Highlights ({} turns: {} you / {} them)\n{}\n\n*(Connect any Tier-2 OpenCode provider for full LLM executive summary & action items.)*",
                    entries.len(),
                    you_cnt,
                    them_cnt,
                    sample.join("\n")
                ),
                "local-extractive",
            )
        }
    };

    let chapter_title = format!("Session #{session_id} Highlights");
    {
        let store = state.store.lock();
        let _ = store.add_chapter(session_id, first_ts, &chapter_title, &summary);
        let _ = store.set_session_notes(session_id, &chapter_title, &summary);
    }

    json!({
        "ok": true,
        "session_id": session_id,
        "source": source,
        "title": chapter_title,
        "summary": summary,
        "entry_count": entries.len(),
    })
}

// ── 5. Live Voice Dubbing TTS (/api/tts/speak) ──

#[derive(Debug, Clone, Deserialize)]
pub struct SpeakReq {
    pub text: String,
    pub provider_id: Option<String>, // "local-sapi" | "openai" | "elevenlabs"
    pub voice: Option<String>,
    pub rate: Option<i32>,
}

pub async fn synthesize_speech_audio(state: &DaemonState, req: SpeakReq) -> Value {
    let text = req.text.trim().to_string();
    if text.is_empty() {
        return json!({ "ok": false, "error": "Empty text" });
    }
    let provider = req.provider_id.unwrap_or_else(|| "local-sapi".into());

    if provider == "openai" {
        if let Ok(Some(cred)) = state.vault.get_provider("openai") {
            let base = cred
                .base_url
                .unwrap_or_else(|| "https://api.openai.com/v1".into());
            let voice = req.voice.as_deref().unwrap_or("alloy");
            if let Ok(resp) = state
                .http
                .post(format!("{}/audio/speech", base.trim_end_matches('/')))
                .bearer_auth(&cred.api_key)
                .json(&json!({
                    "model": "gpt-4o-mini-tts",
                    "voice": voice,
                    "input": text,
                    "response_format": "mp3",
                }))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes().await {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        return json!({
                            "ok": true,
                            "provider": "openai",
                            "mime": "audio/mpeg",
                            "audio_b64": b64,
                        });
                    }
                }
            }
        }
    }

    if provider == "elevenlabs" {
        if let Ok(Some(cred)) = state.vault.get_provider("elevenlabs") {
            let base = cred
                .base_url
                .unwrap_or_else(|| "https://api.elevenlabs.io/v1".into());
            let voice_id = req.voice.as_deref().unwrap_or("21m00Tcm4TlvDq8ikWAM");
            if let Ok(resp) = state
                .http
                .post(format!(
                    "{}/text-to-speech/{voice_id}",
                    base.trim_end_matches('/')
                ))
                .header("xi-api-key", &cred.api_key)
                .json(&json!({
                    "text": text,
                    "model_id": "eleven_multilingual_v2",
                }))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(bytes) = resp.bytes().await {
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&bytes);
                        return json!({
                            "ok": true,
                            "provider": "elevenlabs",
                            "mime": "audio/mpeg",
                            "audio_b64": b64,
                        });
                    }
                }
            }
        }
    }

    // Zero-latency local Windows SAPI fallback (always works offline)
    let rate = req.rate.unwrap_or(1);
    let text_clone = text.clone();
    match tokio::task::spawn_blocking(move || synthesize_windows_sapi_wav(&text_clone, rate)).await {
        Ok(Ok(wav)) if wav.len() > 44 => {
            let b64 = base64::engine::general_purpose::STANDARD.encode(&wav);
            json!({
                "ok": true,
                "provider": "local-sapi",
                "mime": "audio/wav",
                "audio_b64": b64,
            })
        }
        Ok(Err(e)) => json!({ "ok": false, "error": e.to_string() }),
        _ => json!({ "ok": false, "error": "Local speech synthesis unavailable" }),
    }
}

// ── 6. Vision LLM (VLM) OCR & Multimodal Visual Context ──

pub async fn run_vlm_ocr_and_translate(
    state: &DaemonState,
    png_bytes: &[u8],
    target_lang: &str,
    translate: bool,
    provider_hint: Option<&str>,
) -> Result<(String, String), String> {
    let pipe = state.pipeline_cfg.lock().clone();
    let provider_id = provider_hint
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            if state.vault.get_provider("openai").ok().flatten().is_some() {
                "openai"
            } else if state.vault.get_provider("openrouter").ok().flatten().is_some() {
                "openrouter"
            } else {
                &pipe.translation_provider_id
            }
        });

    let cred = state
        .vault
        .get_provider(provider_id)
        .ok()
        .flatten()
        .ok_or_else(|| format!("Connect a Vision-capable provider (OpenAI / OpenRouter / Gemini) in Vault for VLM OCR (tried {provider_id})"))?;

    let base = cred
        .base_url
        .clone()
        .unwrap_or_else(|| match provider_id {
            "openrouter" => "https://openrouter.ai/api/v1".into(),
            "google" | "gemini" => "https://generativelanguage.googleapis.com/v1beta/openai".into(),
            _ => "https://api.openai.com/v1".into(),
        });
    let model = cred.default_model.clone().unwrap_or_else(|| match provider_id {
        "openrouter" => "google/gemini-2.5-flash".into(),
        "google" | "gemini" => "gemini-2.5-flash".into(),
        _ => "gpt-4o-mini".into(),
    });

    let b64 = base64::engine::general_purpose::STANDARD.encode(png_bytes);
    let data_url = format!("data:image/png;base64,{b64}");
    let instruction = if translate {
        format!(
            "Extract ALL visible text in this screenshot accurately, then translate it naturally into {target_lang}. \
             Reply strictly as JSON: {{\"ocr_text\":\"...\",\"translation\":\"...\"}}."
        )
    } else {
        "Extract ALL visible text in this screenshot accurately. Reply strictly as JSON: {\"ocr_text\":\"...\",\"translation\":\"\"}.".to_string()
    };

    let resp = state
        .http
        .post(format!("{}/chat/completions", base.trim_end_matches('/')))
        .bearer_auth(&cred.api_key)
        .json(&json!({
            "model": model,
            "messages": [
                {
                    "role": "user",
                    "content": [
                        { "type": "text", "text": instruction },
                        { "type": "image_url", "image_url": { "url": data_url } }
                    ]
                }
            ],
            "max_tokens": 512,
        }))
        .timeout(Duration::from_secs(25))
        .send()
        .await
        .map_err(|e| engine_core::redact_secrets(&e.to_string()))?;

    if !resp.status().is_success() {
        let code = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "VLM HTTP {code}: {}",
            engine_core::redact_secrets(&body)
        ));
    }
    let val: Value = resp.json().await.map_err(|e| e.to_string())?;
    let content = val["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .trim();

    // Parse strict JSON or clean markdown-fenced JSON
    let cleaned = content
        .trim_start_matches("```json")
        .trim_start_matches("```")
        .trim_end_matches("```")
        .trim();
    if let Ok(parsed) = serde_json::from_str::<Value>(cleaned) {
        let ocr = parsed["ocr_text"].as_str().unwrap_or("").trim().to_string();
        let tr = parsed["translation"].as_str().unwrap_or("").trim().to_string();
        return Ok((ocr, tr));
    }
    Ok((content.to_string(), if translate { content.to_string() } else { String::new() }))
}
