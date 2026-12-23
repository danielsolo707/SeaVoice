//! SeaVoice Live Engine Daemon:
//! - Axum HTTP + SSE server (OBS Browser Source RTL, LAN QR Companion, REST API)
//! - Real WASAPI dual-channel audio capture + live RMS/VAD telemetry SSE
//! - Real Windows DPAPI Credential Vault + OpenCode-compatible multi-provider translator
//! - Real SQLite WAL + FTS5 BM25 history & SRT/Markdown export
//! - Real AnkiConnect v6 client + Local Model downloader
//! - Real read-only MCP (Model Context Protocol) JSON-RPC stdio server

pub mod features;
pub mod live_pro;
pub mod pipeline;
pub mod worker_supervisor;
pub mod ws_asr;

mod auth;
mod handlers_core;
mod handlers_extra;
mod handlers_system;
mod local_providers;
mod mcp;

pub use auth::*;
pub use mcp::*;
pub(crate) use handlers_core::*;
pub(crate) use handlers_extra::*;
pub(crate) use handlers_system::*;
pub use local_providers::DiscoveredLocalModel;
pub(crate) use local_providers::*;

use axum::{
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Json, Response,
    },
    routing::{delete, get, post},
    Router,
};
use engine_audio::{list_audio_devices, AudioDeviceInfo, AudioTelemetry, CaptureSession, CapturedSegment};
use engine_core::{
    redact_secrets, HypothesisBuffer, LanguageConsensusLock, LruTranslationCache, MaxSpeechMode,
    SpeakerChannel,
};
use engine_local_models::{
    builtin_downloadable_catalog, DownloadProgress, InstalledModelRecord, LocalModelStore,
};
use engine_native_win::{
    default_app_rules, get_autostart_enabled, get_foreground_window_info, local_lan_ip,
    pick_media_file_interactive, probe_local_hardware, set_autostart_enabled,
    set_system_audio_ducking, AppAwareRule, HardwareProfile, ProviderCredential, SecureVault,
};
use engine_storage::{render_markdown, render_srt, SeaVoiceStore};
use futures_util::stream::Stream;
use parking_lot::Mutex;
use features::{load_persisted_settings, save_persisted_settings};
use pipeline::{process_captured_segment, PipelineConfig};
use worker_supervisor::{discover_llama_server, LocalLlmServerManager, WorkerRuntimeConfig};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
    io::{BufRead, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};
use tokio::sync::broadcast;
use tokio_stream::{wrappers::BroadcastStream, StreamExt};
use tower_http::cors::{AllowOrigin, CorsLayer};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveSubtitleLine {
    pub id: u64,
    pub speaker: String,
    pub original: String,
    pub translation: String,
    pub lang: String,
    pub partial: bool,
}

pub struct LiveCaptureHandles {
    pub loopback: Option<CaptureSession>,
    #[cfg(windows)]
    pub process_loopback: Option<engine_native_win::ProcessLoopbackSession>,
    pub mic: Option<CaptureSession>,
    pub active_session_id: Option<i64>,
    pub target_app: Option<String>,
    pub capture_mode: String,
}

fn default_overlay_style() -> String {
    "cinema".into()
}
fn default_display_lines() -> String {
    "both".into()
}
fn default_true() -> bool {
    true
}
fn default_auto_hide_sec() -> u32 {
    6
}
fn default_glass_tint() -> f32 {
    0.76
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayPrefs {
    pub layout_mode: String, // "wrap" | "ellipsis" | "shrink" | "rollup"
    pub font_size: u32,
    pub opacity: f32,
    pub theme: String, // "sea" | "dune" | "mineral"
    pub mode: String,  // "day" | "dusk"
    #[serde(default = "default_overlay_style")]
    pub overlay_style: String, // "cinema" | "stream"
    #[serde(default = "default_display_lines")]
    pub display_lines: String, // "both" | "translation" | "original"
    #[serde(default = "default_true")]
    pub text_outline: bool,
    #[serde(default = "default_auto_hide_sec")]
    pub auto_hide_sec: u32,
    #[serde(default)]
    pub click_through: bool,
    #[serde(default = "default_glass_tint")]
    pub glass_tint: f32,
    #[serde(default)]
    pub swap_order: bool,
    #[serde(default)]
    pub original_color: String,
    #[serde(default)]
    pub translation_color: String,
    #[serde(default)]
    pub original_font_size: Option<u32>,
    #[serde(default)]
    pub translation_font_size: Option<u32>,
    #[serde(default)]
    pub original_opacity: Option<f32>,
    #[serde(default)]
    pub translation_opacity: Option<f32>,
    #[serde(default)]
    pub original_bg: String,
    #[serde(default)]
    pub translation_bg: String,
    #[serde(default)]
    pub overlay_x: Option<i32>,
    #[serde(default)]
    pub overlay_y: Option<i32>,
    #[serde(default)]
    pub overlay_w: Option<u32>,
    #[serde(default)]
    pub overlay_h: Option<u32>,
}

/// Strictly accept only safe CSS hex (`#RGB`/`#RRGGBB`/`#RRGGBBAA`) or `rgb()`/`rgba()` colors.
/// Rejects arbitrary CSS strings (e.g. `url(...)`, `;`, `{`, `}`) to prevent style injection.
pub fn sanitize_css_color(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty() {
        return String::new();
    }
    if let Some(hex) = s.strip_prefix('#') {
        if matches!(hex.len(), 3 | 4 | 6 | 8) && hex.chars().all(|c| c.is_ascii_hexdigit()) {
            return format!("#{}", hex.to_ascii_lowercase());
        }
        return String::new();
    }
    let low = s.to_ascii_lowercase();
    if (low.starts_with("rgba(") || low.starts_with("rgb(")) && low.ends_with(')') {
        let inner = &low[low.find('(').unwrap() + 1..low.len() - 1];
        if inner
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, ',' | '.' | ' '))
            && matches!(inner.split(',').count(), 3 | 4)
        {
            return s.to_string();
        }
    }
    String::new()
}

/// Clamp and validate overlay preferences received over HTTP or loaded from disk.
pub fn sanitize_overlay_prefs(mut p: OverlayPrefs) -> OverlayPrefs {
    p.layout_mode = match p.layout_mode.as_str() {
        "wrap" | "ellipsis" | "shrink" | "rollup" => p.layout_mode,
        _ => "rollup".into(),
    };
    p.theme = match p.theme.as_str() {
        "sea" | "dune" | "mineral" => p.theme,
        _ => "sea".into(),
    };
    p.mode = match p.mode.as_str() {
        "day" | "dusk" => p.mode,
        _ => "dusk".into(),
    };
    p.overlay_style = match p.overlay_style.as_str() {
        "cinema" | "stream" => p.overlay_style,
        _ => "cinema".into(),
    };
    p.display_lines = match p.display_lines.as_str() {
        "both" | "translation" | "original" => p.display_lines,
        _ => "both".into(),
    };
    p.font_size = p.font_size.clamp(10, 56);
    p.opacity = if p.opacity.is_finite() { p.opacity.clamp(0.1, 1.0) } else { 0.96 };
    p.glass_tint = if p.glass_tint.is_finite() { p.glass_tint.clamp(0.0, 0.95) } else { 0.76 };
    p.auto_hide_sec = p.auto_hide_sec.min(120);
    p.original_color = sanitize_css_color(&p.original_color);
    p.translation_color = sanitize_css_color(&p.translation_color);
    p.original_bg = sanitize_css_color(&p.original_bg);
    p.translation_bg = sanitize_css_color(&p.translation_bg);
    p.original_font_size = p.original_font_size.map(|v| v.clamp(10, 48));
    p.translation_font_size = p.translation_font_size.map(|v| v.clamp(12, 56));
    p.original_opacity = p.original_opacity.filter(|v| v.is_finite()).map(|v| v.clamp(0.15, 1.0));
    p.translation_opacity = p.translation_opacity.filter(|v| v.is_finite()).map(|v| v.clamp(0.15, 1.0));
    p.overlay_x = p.overlay_x.map(|v| v.clamp(-8192, 16384));
    p.overlay_y = p.overlay_y.map(|v| v.clamp(-8192, 16384));
    p.overlay_w = p.overlay_w.map(|v| v.clamp(180, 4096));
    p.overlay_h = p.overlay_h.map(|v| v.clamp(64, 2160));
    p
}

impl Default for OverlayPrefs {
    fn default() -> Self {
        Self {
            layout_mode: "rollup".into(),
            font_size: 20,
            opacity: 0.96,
            theme: "sea".into(),
            mode: "dusk".into(),
            overlay_style: "cinema".into(),
            display_lines: "both".into(),
            text_outline: true,
            auto_hide_sec: 6,
            click_through: false,
            glass_tint: 0.76,
            swap_order: false,
            original_color: String::new(),
            translation_color: String::new(),
            original_font_size: None,
            translation_font_size: None,
            original_opacity: None,
            translation_opacity: None,
            original_bg: String::new(),
            translation_bg: String::new(),
            overlay_x: None,
            overlay_y: None,
            overlay_w: None,
            overlay_h: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticEvent {
    pub id: u64,
    pub ts: f64,
    pub level: String, // "error" | "warn" | "info"
    pub source: String,
    pub message: String,
    pub detail: Option<String>,
    pub fix_hint: Option<String>,
}

pub struct DaemonState {
    pub data_dir: PathBuf,
    pub store: Mutex<SeaVoiceStore>,
    pub vault: SecureVault,
    pub models: LocalModelStore,
    pub http: reqwest::Client,
    pub local_http: reqwest::Client,
    pub tx: broadcast::Sender<LiveSubtitleLine>,
    pub telemetry_tx: broadcast::Sender<AudioTelemetry>,
    pub segment_tx: broadcast::Sender<CapturedSegment>,
    pub download_tx: broadcast::Sender<DownloadProgress>,
    pub download_cancels: Mutex<HashMap<String, Arc<AtomicBool>>>,
    pub pipeline_cfg: Mutex<PipelineConfig>,
    pub recent: Mutex<Vec<LiveSubtitleLine>>,
    pub app_rules: Mutex<Vec<AppAwareRule>>,
    pub capture: Mutex<LiveCaptureHandles>,
    pub llm_mgr: Mutex<LocalLlmServerManager>,
    pub worker_cfg: Mutex<WorkerRuntimeConfig>,
    pub transcribe: Arc<engine_transcribe::TranscribeEngine>,
    pub last_pipeline_error: Mutex<Option<String>>,
    pub overlay_prefs: Mutex<OverlayPrefs>,
    pub hardware_cache: Mutex<Option<(Instant, HardwareProfile)>>,
    pub devices_cache: Mutex<Option<(Instant, Vec<AudioDeviceInfo>)>>,
    pub worker_health_cache: Mutex<Option<(Instant, String, Option<Value>)>>,
    pub lms_disk_cache: Mutex<Option<(Instant, Vec<DiscoveredLocalModel>)>>,
    pub bootstrap_in_progress: AtomicBool,
    pub translation_cache: Mutex<LruTranslationCache>,
    pub live_reset_gen: AtomicU64,
    pub last_speech_epoch: AtomicU64,
    /// Last finalized local ASR inference time in ms (drives adaptive CPU partial gating).
    pub last_asr_elapsed_ms: AtomicU64,
    /// Live translation latency, TTFT, and cache counters for real-time observability.
    pub last_translate_ms: AtomicU64,
    pub last_translate_ttft_ms: AtomicU64,
    pub translate_cache_hits: AtomicU64,
    pub translate_cache_misses: AtomicU64,
    pub worker_expected_running: AtomicBool,
    pub diagnostics_log: Mutex<VecDeque<DiagnosticEvent>>,
    pub diag_seq: AtomicU64,
    pub allow_lan: bool,
    pub port: Mutex<u16>,
    /// Per-install random token required on every mutating endpoint.
    /// Only the Tauri UI learns it (via IPC); a web page in the user's
    /// browser never sees it, so it cannot drive the daemon.
    pub auth_token: String,
    /// Ephemeral LAN companion room token (embedded in QR URL; protects `/api/room/*` when `--allow-lan`).
    pub room_token: String,
    /// Per `(line_id, lang)` locks so concurrent companion viewers coalesce into one LLM call.
    pub room_locks: Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>,
}

impl DaemonState {
    pub fn new(
        db_path: Option<PathBuf>,
        allow_lan: bool,
    ) -> Result<Arc<Self>, engine_storage::StorageError> {
        let data_dir = db_path
            .as_ref()
            .and_then(|p| p.parent().map(PathBuf::from))
            .unwrap_or_else(|| std::env::temp_dir().join("seavoice-mem"));
        let store = match db_path {
            Some(p) => SeaVoiceStore::open(p)?,
            None => SeaVoiceStore::open_in_memory()?,
        };
        let (tx, _) = broadcast::channel(256);
        let (telemetry_tx, _) = broadcast::channel(64);
        let (segment_tx, _) = broadcast::channel(128);
        let (download_tx, _) = broadcast::channel(64);
        let http = reqwest::Client::builder()
            .user_agent("SeaVoice/0.1")
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let local_http = reqwest::Client::builder()
            .user_agent("SeaVoice/0.1")
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let persisted = load_persisted_settings(&data_dir);
        let init_pipe = persisted
            .as_ref()
            .map(|s| s.pipeline.clone())
            .unwrap_or_default();
        let init_worker = persisted
            .as_ref()
            .map(|s| s.worker.clone())
            .unwrap_or_default();
        let init_overlay = persisted
            .as_ref()
            .map(|s| sanitize_overlay_prefs(s.overlay.clone()))
            .unwrap_or_default();

        let auth_token = load_or_create_daemon_token(&data_dir);
        let room_token: String = engine_native_win::os_random_bytes(12)
            .map(|b| b.iter().map(|x| format!("{x:02x}")).collect())
            .unwrap_or_else(|_| auth_token.chars().take(24).collect());
        let state = Arc::new(Self {
            vault: SecureVault::new(data_dir.join("vault.json")),
            models: LocalModelStore::new(data_dir.join("models")),
            data_dir,
            store: Mutex::new(store),
            http,
            local_http,
            tx,
            telemetry_tx,
            segment_tx,
            download_tx,
            download_cancels: Mutex::new(HashMap::new()),
            pipeline_cfg: Mutex::new(init_pipe),
            recent: Mutex::new(Vec::new()),
            app_rules: Mutex::new(default_app_rules()),
            capture: Mutex::new(LiveCaptureHandles {
                loopback: None,
                #[cfg(windows)]
                process_loopback: None,
                mic: None,
                active_session_id: None,
                target_app: None,
                capture_mode: "idle".into(),
            }),
            llm_mgr: Mutex::new(LocalLlmServerManager::default()),
            worker_cfg: Mutex::new(init_worker),
            transcribe: Arc::new(engine_transcribe::TranscribeEngine::default()),
            last_pipeline_error: Mutex::new(None),
            overlay_prefs: Mutex::new(init_overlay),
            hardware_cache: Mutex::new(None),
            devices_cache: Mutex::new(None),
            worker_health_cache: Mutex::new(None),
            lms_disk_cache: Mutex::new(None),
            bootstrap_in_progress: AtomicBool::new(false),
            translation_cache: Mutex::new(LruTranslationCache::new(256)),
            live_reset_gen: AtomicU64::new(0),
            last_speech_epoch: AtomicU64::new(0),
            last_asr_elapsed_ms: AtomicU64::new(0),
            last_translate_ms: AtomicU64::new(0),
            last_translate_ttft_ms: AtomicU64::new(0),
            translate_cache_hits: AtomicU64::new(0),
            translate_cache_misses: AtomicU64::new(0),
            worker_expected_running: AtomicBool::new(false),
            diagnostics_log: Mutex::new(VecDeque::with_capacity(80)),
            diag_seq: AtomicU64::new(1),
            allow_lan,
            port: Mutex::new(8787),
            auth_token,
            room_token,
            room_locks: Mutex::new(HashMap::new()),
        });

        let prereq = live_pro::detect_system_prereqs(&state.data_dir);
        if let Some(warn_msg) = prereq["warning_message"].as_str() {
            state.log_event(
                "warn",
                "vulkan-sdk",
                warn_msg.to_string(),
                Some(format!("Official SDK: {}", live_pro::VULKAN_SDK_OFFICIAL_PAGE)),
                Some("Open Compute & Models → Status & Hardware and click 'Download Vulkan SDK'.".into()),
            );
        }

        Ok(state)
    }

    pub fn touch_last_speech(&self) {
        self.last_speech_epoch
            .store(unix_now() as u64, Ordering::Relaxed);
    }

    pub fn log_event(
        &self,
        level: &str,
        source: &str,
        message: impl Into<String>,
        detail: Option<String>,
        fix_hint: Option<String>,
    ) {
        let ev = DiagnosticEvent {
            id: self.diag_seq.fetch_add(1, Ordering::Relaxed),
            ts: unix_now(),
            level: level.to_string(),
            source: source.to_string(),
            message: redact_secrets(&message.into()),
            detail: detail.map(|d| redact_secrets(&d)),
            fix_hint,
        };
        let mut log = self.diagnostics_log.lock();
        if log.len() >= 80 {
            log.pop_front();
        }
        log.push_back(ev);
    }

    pub fn record_and_broadcast(&self, line: LiveSubtitleLine) {
        self.record_and_broadcast_timed(line, 2.5);
    }

    pub fn record_and_broadcast_timed(&self, line: LiveSubtitleLine, duration_sec: f64) {
        let privacy_mode = self.pipeline_cfg.lock().privacy_mode;
        if !line.partial && !privacy_mode {
            let sid = {
                let mut cap = self.capture.lock();
                match cap.active_session_id {
                    Some(id) => Some(id),
                    None => {
                        let created = self
                            .store
                            .lock()
                            .new_session("Live Session", "live", unix_now())
                            .ok();
                        cap.active_session_id = created;
                        created
                    }
                }
            };
            if let Some(session_id) = sid {
                let dur = if duration_sec.is_finite() && duration_sec > 0.0 {
                    duration_sec.clamp(0.3, 30.0)
                } else {
                    2.5
                };
                let _ = self.store.lock().add_entry(
                    session_id,
                    unix_now(),
                    dur,
                    &line.speaker,
                    &line.lang,
                    &line.original,
                    &line.translation,
                );
            }
        }
        {
            let mut recent = self.recent.lock();
            if let Some(slot) = recent.iter_mut().find(|l| l.id == line.id) {
                *slot = line.clone();
            } else {
                recent.push(line.clone());
                if recent.len() > 200 {
                    let overflow = recent.len() - 200;
                    recent.drain(0..overflow);
                }
            }
        }
        let _ = self.tx.send(line);
    }

    /// Collect all finalized entries for the active DB session (never truncated at 200 lines),
    /// falling back to the in-memory `recent` buffer when no DB session exists (e.g. privacy mode).
    pub fn active_session_entries(&self) -> Vec<engine_storage::TranscriptEntry> {
        let sid = self.capture.lock().active_session_id;
        if let Some(session_id) = sid {
            if let Ok(entries) = self.store.lock().get_entries(session_id) {
                if !entries.is_empty() {
                    return entries;
                }
            }
        }
        let base_ts = unix_now();
        let finals: Vec<LiveSubtitleLine> = self
            .recent
            .lock()
            .iter()
            .filter(|l| !l.partial && l.id != 0 && !l.original.trim().is_empty())
            .cloned()
            .collect();
        finals
            .into_iter()
            .enumerate()
            .map(|(i, l)| engine_storage::TranscriptEntry {
                id: l.id as i64,
                session_id: sid.unwrap_or(0),
                ts: base_ts + (i as f64) * 3.0,
                dur: 2.5,
                speaker: l.speaker,
                lang: l.lang,
                original: l.original,
                translation: l.translation,
            })
            .collect()
    }
}

pub fn spawn_live_pipeline(state: Arc<DaemonState>) {
    let mut rx = state.segment_tx.subscribe();
    tokio::spawn(async move {
        let mut recent_them = Vec::new();
        let mut hyp_them = HypothesisBuffer::new();
        let mut hyp_you = HypothesisBuffer::new();
        let mut lang_lock = LanguageConsensusLock::new(2);
        let context_pairs = Arc::new(Mutex::new(pipeline::OrderedContextBuffer::new(12)));
        let translate_sem = Arc::new(tokio::sync::Semaphore::new(3));
        let mut seen_gen = state.live_reset_gen.load(Ordering::Relaxed);
        let (mut last_src, mut last_tgt, mut last_preset, mut last_custom) = {
            let c = state.pipeline_cfg.lock();
            (
                c.asr_language.clone(),
                c.target_language.clone(),
                c.prompt_preset.clone(),
                c.custom_prompt.clone(),
            )
        };
        loop {
            match rx.recv().await {
                Ok(seg) => {
                    let cur_gen = state.live_reset_gen.load(Ordering::Relaxed);
                    let (cur_src, cur_tgt, cur_preset, cur_custom) = {
                        let c = state.pipeline_cfg.lock();
                        (
                            c.asr_language.clone(),
                            c.target_language.clone(),
                            c.prompt_preset.clone(),
                            c.custom_prompt.clone(),
                        )
                    };
                    if cur_gen != seen_gen || cur_src != last_src {
                        seen_gen = cur_gen;
                        last_src = cur_src;
                        last_tgt = cur_tgt;
                        last_preset = cur_preset;
                        last_custom = cur_custom;
                        lang_lock.reset();
                        context_pairs.lock().clear();
                        recent_them.clear();
                        hyp_them = HypothesisBuffer::new();
                        hyp_you = HypothesisBuffer::new();
                    } else if cur_tgt != last_tgt
                        || cur_preset != last_preset
                        || cur_custom != last_custom
                    {
                        // Switching target language or style invalidates few-shot translation context
                        // without discarding ASR consensus lock or echo-guard state.
                        last_tgt = cur_tgt;
                        last_preset = cur_preset;
                        last_custom = cur_custom;
                        context_pairs.lock().clear();
                    }
                    process_captured_segment(
                        state.clone(),
                        seg,
                        &mut recent_them,
                        &mut hyp_them,
                        &mut hyp_you,
                        &mut lang_lock,
                        context_pairs.clone(),
                        translate_sem.clone(),
                    )
                    .await
                }
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!("Live ASR pipeline lagged and dropped {skipped} audio segment(s)");
                    state.log_event(
                        "warn",
                        "audio",
                        format!("Dropped {skipped} queued audio segment(s) because ASR fell behind"),
                        None,
                        Some("Switch to a faster speech model or enable GPU acceleration.".into()),
                    );
                    hyp_them.reset();
                    hyp_you.reset();
                    continue;
                }
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
}

/// Pure-Rust Memory Watchdog:
/// Periodically monitors single-process RSS + GPU VRAM while idle and cleanly recycles
/// cached translation strings if approaching the memory ceiling (zero Python subprocesses!).
pub fn spawn_worker_watchdog(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(20)).await;
            if state.bootstrap_in_progress.load(Ordering::Relaxed) {
                continue;
            }
            let now_sec = unix_now() as u64;
            let last_sp = state.last_speech_epoch.load(Ordering::Relaxed);
            if now_sec.saturating_sub(last_sp) < 30 {
                continue;
            }
            let snap = live_pro::collect_memory_snapshot(&state).await;
            if snap["ceiling_warn"].as_bool().unwrap_or(false) {
                state.translation_cache.lock().clear();
                state.log_event(
                    "warn",
                    "watchdog",
                    "Memory ceiling reached while idle — cleared translation cache",
                    None,
                    None,
                );
            }
        }
    });
}


fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}


pub fn build_router(state: Arc<DaemonState>) -> Router {
    // CORS is restricted to the same origin allowlist the guard enforces
    // (Tauri webview + localhost + optional LAN). Never Any: with Any, any
    // website could read daemon responses, not just send requests.
    let allow_lan = state.allow_lan;
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::predicate(move |origin: &HeaderValue, _parts| {
            origin
                .to_str()
                .map(|o| origin_allowed(o, allow_lan))
                .unwrap_or(false)
        }))
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            header::RANGE,
            HeaderName::from_static(DAEMON_TOKEN_HEADER),
        ]);

    Router::new()
        .route("/", get(obs_page))
        .route("/api/health", get(api_health))
        .route("/api/hardware", get(api_hardware))
        .route("/api/devices", get(api_devices))
        .route("/api/active-app", get(api_active_app))
        .route("/api/qr", get(api_qr))
        .route("/api/room/translate", get(api_room_translate))
        .route("/api/live/start", post(api_live_start))
        .route("/api/live/stop", post(api_live_stop))
        .route("/api/live/status", get(api_live_status))
        .route("/api/telemetry", get(api_telemetry))
        .route("/api/state", get(api_state))
        .route("/api/publish", post(api_publish))
        .route("/api/events", get(api_events))
        .route("/api/sessions", get(api_sessions))
        .route("/api/sessions/{id}/export", get(api_session_export))
        .route("/api/search", get(api_search))
        .route("/api/app-rules", get(api_app_rules))
        .route("/api/vault/providers", get(api_vault_list))
        .route("/api/vault/connect", post(api_vault_connect))
        .route("/api/vault/providers/{id}", delete(api_vault_delete))
        .route("/api/translate", post(api_translate))
        .route("/api/lookup", post(api_lookup))
        .route("/api/anki/test", post(api_anki_test))
        .route("/api/anki/add", post(api_anki_add))
        .route("/api/pipeline/config", get(api_pipeline_get).post(api_pipeline_set))
        .route("/api/pipeline/diagnostics", get(api_pipeline_diagnostics))
        .route("/api/local/providers", get(api_local_providers))
        .route("/api/local/providers/connect", post(api_local_provider_connect))
        .route("/api/local/providers/unload", post(api_local_provider_unload))
        .route("/api/local/bootstrap", post(api_local_bootstrap))
        .route("/api/asr/load", post(api_asr_load))
        .route("/api/asr/unload", post(api_asr_unload))
        .route("/api/diagnostics/logs", get(api_diagnostics_logs))
        .route("/api/diagnostics/clear", post(api_diagnostics_clear))
        .route("/api/overlay/prefs", get(api_overlay_prefs_get).post(api_overlay_prefs_set))
        .route("/api/models/installed", get(api_models_installed))
        .route("/api/models/catalog", get(api_models_catalog))
        .route("/api/models/download", post(api_models_download))
        .route("/api/models/install-runtime", post(api_models_install_runtime))
        .route("/api/models/cancel/{id}", post(api_models_cancel))
        .route("/api/models/progress", get(api_models_progress))
        .route("/api/audio/duck", post(api_audio_duck))
        .route("/api/system/autostart", get(api_autostart_get).post(api_autostart_set))
        .route("/api/system/pick-file", post(api_system_pick_file))
        .route("/api/llm/status", get(api_llm_status))
        .route("/api/llm/start", post(api_llm_start))
        .route("/api/llm/stop", post(api_llm_stop))
        .route("/api/media/file", get(api_media_file))
        .route("/api/worker/status", get(api_worker_status))
        .route("/api/models/verify", get(api_models_verify))
        .route("/api/models/repair", post(api_models_repair))
        .route("/api/models/found", get(api_models_found))
        .route("/api/models/add-file", post(api_models_add_file))
        .route("/api/models/custom/{id}", delete(api_models_delete_custom))
        .route("/api/system/prereqs", get(api_system_prereqs))
        .route("/api/system/install-vulkan", post(api_system_install_vulkan))
        .route("/api/translate/benchmark", post(api_translate_benchmark))
        .route("/api/system/memory", get(api_system_memory))
        .route("/api/worker/restart", post(api_worker_restart))
        .route("/api/live/clear", post(api_live_clear))
        .route("/api/live/retranslate", post(api_live_retranslate))
        .route("/api/live/export", get(api_live_export))
        .route("/api/live/summarize", post(api_live_summarize))
        .route("/api/audio/apps", get(api_audio_apps))
        .route("/api/sessions/{id}/entries", get(api_session_entries))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            daemon_guard,
        ))
        .layer(cors)
        .with_state(state)
}


pub fn clear_live_subtitles(st: &DaemonState) {
    st.recent.lock().clear();
    st.translation_cache.lock().clear();
    st.live_reset_gen.fetch_add(1, Ordering::SeqCst);
    let _ = st.tx.send(LiveSubtitleLine {
        id: 0,
        speaker: "system".into(),
        original: String::new(),
        translation: String::new(),
        lang: "clear".into(),
        partial: false,
    });
}

pub fn toggle_live_capture_quick(st: &DaemonState) -> bool {
    let mut cap = st.capture.lock();
    let running = cap.loopback.is_some() || cap.mic.is_some() || {
        #[cfg(windows)]
        { cap.process_loopback.is_some() }
        #[cfg(not(windows))]
        { false }
    };
    if running {
        if let Some(mut old) = cap.loopback.take() {
            old.stop();
        }
        #[cfg(windows)]
        if let Some(mut old) = cap.process_loopback.take() {
            old.stop();
        }
        if let Some(mut old) = cap.mic.take() {
            old.stop();
        }
        cap.capture_mode = "idle".into();
        if let Some(sid) = cap.active_session_id.take() {
            let _ = st.store.lock().end_session(sid, unix_now());
        }
        false
    } else {
        if let Ok(sess) = CaptureSession::start(
            None,
            SpeakerChannel::Them,
            0.006,
            MaxSpeechMode::Auto,
            st.telemetry_tx.clone(),
            st.segment_tx.clone(),
        ) {
            cap.loopback = Some(sess);
            if let Ok(sid) = st.store.lock().new_session("Live Session", "live", unix_now()) {
                cap.active_session_id = Some(sid);
            }
            true
        } else {
            false
        }
    }
}

async fn api_live_clear(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    clear_live_subtitles(&st);
    Json(json!({ "ok": true })).into_response()
}

async fn api_live_export(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(p): Query<ExportParams>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let fmt = p.format.unwrap_or_else(|| "srt".into());
    let entries = st.active_session_entries();
    let content = live_pro::export_entries_format(&entries, &fmt);
    Json(json!({
        "ok": true,
        "format": fmt,
        "count": entries.len(),
        "content": content,
    }))
    .into_response()
}

pub async fn serve(addr: SocketAddr, state: Arc<DaemonState>) -> std::io::Result<()> {
    *state.port.lock() = addr.port();
    spawn_live_pipeline(state.clone());
    spawn_worker_watchdog(state.clone());
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, build_router(state)).await
}


#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(windows)]
    use engine_native_win::{bmp_to_png_bytes, capture_screen_region_bmp};

    #[test]
    fn host_guard_blocks_dns_rebinding() {
        assert!(host_allowed(Some("127.0.0.1:8787"), false));
        assert!(host_allowed(Some("localhost:8787"), false));
        assert!(host_allowed(Some("[::1]:8787"), false));
        assert!(host_allowed(Some("[::1]"), false));
        assert!(host_allowed(Some("::1"), false));
        assert!(!host_allowed(Some("[::1]evil.example.com"), false));
        assert!(!host_allowed(Some("evil.example.com"), false));
        assert!(!host_allowed(Some("192.168.1.25:8787"), false));
        assert!(host_allowed(Some("192.168.1.25:8787"), true));
    }

    #[test]
    fn origin_allowlist_blocks_evil_sites() {
        assert!(origin_allowed("http://tauri.localhost", false));
        assert!(origin_allowed("https://tauri.localhost", false));
        assert!(origin_allowed("tauri://localhost", false));
        assert!(origin_allowed("http://127.0.0.1:8787", false));
        assert!(origin_allowed("http://localhost:1420", false));
        assert!(!origin_allowed("https://evil.example.com", false));
        assert!(!origin_allowed("https://tauri.localhost.evil.com", false));
        assert!(!origin_allowed("http://192.168.1.25:8787", false));
        assert!(origin_allowed("http://192.168.1.25:8787", true));
        assert!(!origin_allowed("null", false));
        assert!(!origin_allowed("file://", false));
    }

    #[test]
    fn worker_proxy_never_leaks_stored_token_or_hits_metadata() {
        assert!(same_worker_endpoint(
            "http://127.0.0.1:8890/",
            "http://127.0.0.1:8890"
        ));
        assert!(!same_worker_endpoint(
            "https://attacker.example.com",
            "http://127.0.0.1:8890"
        ));
        assert!(worker_target_blocked("http://169.254.169.254/latest/meta-data"));
        assert!(worker_target_blocked("http://metadata.google.internal/"));
        assert!(worker_target_blocked("file:///etc/passwd"));
        assert!(!worker_target_blocked("http://127.0.0.1:8890"));
        assert!(!worker_target_blocked("https://worker.example.com"));
    }

    #[test]
    fn daemon_token_is_stable_per_install() {
        let dir = std::env::temp_dir().join(format!(
            "seavoice-token-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let first = load_or_create_daemon_token(&dir);
        let second = load_or_create_daemon_token(&dir);
        assert_eq!(first, second);
        assert_eq!(first.len(), 64);
        assert!(first.chars().all(|c| c.is_ascii_hexdigit()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_stdio_tools_search_and_return_markdown() {
        let store = SeaVoiceStore::open_in_memory().unwrap();
        let sid = store.new_session("Architecture Review", "meetings", 500.0).unwrap();
        store
            .add_entry(sid, 501.0, 2.0, "you", "fa", "تست سیستم MCP", "Testing MCP server")
            .unwrap();

        let list =
            handle_mcp_request(&store, &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 3);

        let search = handle_mcp_request(
            &store,
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_transcripts","arguments":{"query":"MCP"}}}),
        );
        let body = search["result"]["content"][0]["text"].as_str().unwrap();
        assert!(body.contains("تست سیستم MCP"));
    }

    #[test]
    fn qr_svg_generator_renders_valid_svg() {
        let code = QrCode::new(b"http://192.168.1.10:8787/").unwrap();
        let svg_str = code.render::<svg::Color>().min_dimensions(120, 120).build();
        assert!(svg_str.contains("<svg"));
        assert!(svg_str.contains("</svg>"));
    }

    #[test]
    fn wav_encoder_writes_valid_riff_pcm_header() {
        let samples = vec![0.0f32, 0.5, -0.5, 1.0];
        let wav = pipeline::encode_wav_16k_mono(&samples, 16_000);
        assert_eq!(&wav[0..4], b"RIFF");
        assert_eq!(&wav[8..12], b"WAVE");
        assert_eq!(&wav[36..40], b"data");
        assert_eq!(wav.len(), 44 + samples.len() * 2);
    }

    #[tokio::test]
    async fn end_to_end_asr_and_download_verified_against_local_http() {
        // Spin up a local mock Axum server acting as OpenAI/Groq ASR + Model Mirror
        let payload_bytes = b"seavoice-verified-gguf-test-payload".to_vec();
        let expected_sha = {
            use sha2::{Digest, Sha256};
            let mut h = Sha256::new();
            h.update(&payload_bytes);
            hex::encode(h.finalize())
        };
        let dl_bytes = payload_bytes.clone();

        let mock_app = Router::new()
            .route(
                "/v1/audio/transcriptions",
                post(|| async { Json(json!({ "text": "Hello SeaVoice!", "language": "en" })) }),
            )
            .route(
                "/model.gguf",
                get(move || {
                    let b = dl_bytes.clone();
                    async move { b }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, mock_app).await;
        });

        let dir = std::env::temp_dir().join(format!("seavoice_e2e_{}", std::process::id()));
        let state = DaemonState::new(Some(dir.join("e2e.db")), false).unwrap();

        // 1. Test live multipart WAV ASR call
        let wav = pipeline::encode_wav_16k_mono(&vec![0.1f32; 1600], 16_000);
        let mut cfg = PipelineConfig::default();
        cfg.asr_tier = "cloud-api".into();
        cfg.asr_provider_id = "groq".into();
        let asr = pipeline::transcribe_wav_bytes(
            &state.local_http,
            &state.vault,
            &cfg,
            wav,
            Some(&format!("http://{addr}/v1")),
            None,
        )
        .await
        .unwrap();
        assert_eq!(asr.text, "Hello SeaVoice!");
        assert_eq!(asr.language, "en");

        // 2. Test verified SHA-256 download + progress broadcast
        let mut rx = state.download_tx.subscribe();
        let (path, digest, sz) = state
            .models
            .download_verified(
                "test-model",
                &[format!("http://{addr}/model.gguf")],
                "test/model.gguf",
                Some(&expected_sha),
                Some(payload_bytes.len() as u64),
                Some(&state.download_tx),
                None,
            )
            .await
            .unwrap();
        assert!(path.is_file());
        assert_eq!(digest, expected_sha);
        assert_eq!(sz as usize, payload_bytes.len());
        let mut saw_installed = false;
        while let Ok(ev) = rx.try_recv() {
            if ev.stage == "installed" {
                saw_installed = true;
            }
        }
        assert!(saw_installed);

        // 3. Test Win32 GDI screen capture returns valid BMP header
        #[cfg(windows)]
        {
            let bmp = capture_screen_region_bmp(0, 0, 64, 64).unwrap();
            assert_eq!(&bmp[0..2], b"BM");
            assert!(bmp.len() > 54);
        }

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }


    #[tokio::test]
    async fn settings_persist_across_reopen() {
        let dir = std::env::temp_dir().join(format!("seavoice_p5_{}", std::process::id()));
        let db = dir.join("p5.db");
        {
            let st = DaemonState::new(Some(db.clone()), false).unwrap();
            st.pipeline_cfg.lock().vocabulary = "SeaVoicePersistToken".into();
            features::save_persisted_settings(&st);

        }
        // Re-open DaemonState from same directory and verify settings persisted cleanly
        let st2 = DaemonState::new(Some(db), false).unwrap();
        assert_eq!(st2.pipeline_cfg.lock().vocabulary, "SeaVoicePersistToken");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn bmp_to_png_and_single_instance_mutex_work() {
        #[cfg(windows)]
        {
            let bmp = capture_screen_region_bmp(0, 0, 32, 32).unwrap();
            let png = bmp_to_png_bytes(&bmp).unwrap();
            assert_eq!(&png[0..8], b"\x89PNG\r\n\x1a\n");

            let name = format!("Local\\SeaVoiceTestMutex_{}", std::process::id());
            let g1 = engine_native_win::SingleInstanceGuard::acquire(&name);
            assert!(g1.is_some());
            let g2 = engine_native_win::SingleInstanceGuard::acquire(&name);
            assert!(g2.is_none());
            drop(g1);
            let g3 = engine_native_win::SingleInstanceGuard::acquire(&name);
            assert!(g3.is_some());
        }
    }

    #[tokio::test]
    async fn local_provider_discovery_detects_lmstudio_models_and_strips_think() {
        assert_eq!(
            strip_thinking_tags("<think>reasoning here</think>\nسلام دنیا!"),
            "سلام دنیا!"
        );

        let mock_lm = Router::new()
            .route(
                "/v1/models",
                get(|| async {
                    Json(json!({
                        "data": [
                            { "id": "qwen2.5-7b-instruct", "owned_by": "lmstudio" },
                            { "id": "text-embedding-nomic", "owned_by": "lmstudio" }
                        ]
                    }))
                }),
            )
            .route(
                "/api/v0/models",
                get(|| async {
                    Json(json!({
                        "data": [
                            {
                                "id": "qwen2.5-7b-instruct",
                                "type": "llm",
                                "state": "loaded",
                                "quantization": "Q4_K_M",
                                "max_context_length": 32768
                            }
                        ]
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, mock_lm).await;
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let base = format!("http://{addr}/v1");
        let discovered = probe_local_provider(
            &client,
            "lmstudio",
            "LM Studio",
            &base,
            None,
            "hint",
            "lmstudio",
            "qwen2.5-7b-instruct",
            None,
        )
        .await;

        assert!(discovered.online);
        assert!(discovered.active);
        assert_eq!(discovered.models.len(), 1);
        assert_eq!(discovered.models[0].id, "qwen2.5-7b-instruct");
        assert_eq!(discovered.models[0].loaded, Some(true));
        assert_eq!(discovered.models[0].quantization.as_deref(), Some("Q4_K_M"));

        let parsed = parse_lms_ls_json(
            "Starting local model service...\n[{\"type\":\"llm\",\"modelKey\":\"qwen2.5-7b-instruct\",\"displayName\":\"Qwen2.5 7B Instruct\",\"paramsString\":\"7B\",\"sizeBytes\":4088459680,\"quantization\":{\"name\":\"Q3_K_L\"}},{\"type\":\"embedding\",\"modelKey\":\"nomic-embed\"}]",
        );
        assert_eq!(parsed.len(), 1);
        assert_eq!(parsed[0].id, "qwen2.5-7b-instruct");
        assert_eq!(parsed[0].display_name.as_deref(), Some("Qwen2.5 7B Instruct"));
        assert_eq!(parsed[0].quantization.as_deref(), Some("Q3_K_L"));

        srv.abort();
    }

    #[tokio::test]
    async fn sse_preserves_split_utf8_and_aborts_repetition_loop() {
        use axum::body::{Body, Bytes};
        use std::sync::atomic::AtomicUsize;

        let chunks_sent = Arc::new(AtomicUsize::new(0));
        let counter = chunks_sent.clone();
        let mock = Router::new()
            .route(
                "/utf8/chat/completions",
                post(|| async {
                    let line = "data: {\"choices\":[{\"delta\":{\"content\":\"سلام دنیا 你好世界 🔥\"}}]}\n\n";
                    let mut parts: Vec<Result<Bytes, std::io::Error>> = line
                        .as_bytes()
                        .to_vec()
                        .into_iter()
                        .map(|b| Ok(Bytes::from(vec![b])))
                        .collect();
                    parts.push(Ok(Bytes::from_static(b"data: [DONE]\n\n")));
                    Response::builder()
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(futures_util::stream::iter(parts)))
                        .unwrap()
                }),
            )
            .route(
                "/loop/chat/completions",
                post(move || {
                    let c = counter.clone();
                    async move {
                        let s = futures_util::stream::unfold(0usize, move |i| {
                            let c2 = c.clone();
                            async move {
                                if i >= 40 {
                                    return None;
                                }
                                c2.fetch_add(1, Ordering::Relaxed);
                                tokio::time::sleep(Duration::from_millis(8)).await;
                                Some((
                                    Ok::<Bytes, std::io::Error>(Bytes::from_static(
                                        b"data: {\"choices\":[{\"delta\":{\"content\":\"hello world \"}}]}\n\n",
                                    )),
                                    i + 1,
                                ))
                            }
                        });
                        Response::builder()
                            .header(header::CONTENT_TYPE, "text/event-stream")
                            .body(Body::from_stream(s))
                            .unwrap()
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        });

        let dir = std::env::temp_dir().join(format!("seavoice_sse_utf8_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
        let cred_utf8: ProviderCredential = serde_json::from_value(json!({
            "provider_id": "openai-compatible",
            "api_key": "dummy",
            "base_url": format!("http://{addr}/utf8"),
            "default_model": "mock"
        }))
        .unwrap();
        st.vault.set_provider(&cred_utf8).unwrap();
        {
            let mut c = st.pipeline_cfg.lock();
            c.translation_provider_id = "openai-compatible".into();
            c.translation_model = "mock".into();
            c.streaming = true;
        }
        let (tr, _, _) = live_pro::translate_with_streaming_and_context(
            &st, 1, "them", "Hello", "en", "fa", &[], "",
        )
        .await
        .unwrap();
        assert_eq!(tr, "سلام دنیا 你好世界 🔥");
        assert!(!tr.contains('\u{FFFD}'));

        let cred_loop: ProviderCredential = serde_json::from_value(json!({
            "provider_id": "openai-compatible",
            "api_key": "dummy",
            "base_url": format!("http://{addr}/loop"),
            "default_model": "mock"
        }))
        .unwrap();
        st.vault.set_provider(&cred_loop).unwrap();
        st.translation_cache.lock().clear();
        chunks_sent.store(0, Ordering::Relaxed);
        let loop_res = live_pro::translate_with_streaming_and_context(
            &st, 2, "them", "Loop test", "en", "fa", &[], "",
        )
        .await;
        assert!(loop_res.is_err());
        assert!(chunks_sent.load(Ordering::Relaxed) < 25, "outer SSE loop did not abort early");

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn vault_key_never_leaks_to_override_base_url_and_export_keeps_full_session() {
        let dir = std::env::temp_dir().join(format!("seavoice_vault_export_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
        let cred: ProviderCredential = serde_json::from_value(json!({
            "provider_id": "openai",
            "api_key": "sk-proj-VAULTSECRET999999999"
        }))
        .unwrap();
        st.vault.set_provider(&cred).unwrap();
        let req = TranslateApiReq {
            provider_id: "openai".into(),
            model: Some("gpt-4o-mini".into()),
            base_url: Some("http://127.0.0.1:1/v1".into()),
            api_key: None,
            text: "hi".into(),
            source_lang: Some("en".into()),
            target_lang: "fa".into(),
            glossary: None,
            publish: Some(false),
        };
        let err = execute_translation(&st, &req).await.unwrap_err();
        assert!(err.contains("Refusing to send stored vault API key"), "unexpected error: {err}");

        for i in 1..=260u64 {
            st.record_and_broadcast_timed(
                LiveSubtitleLine {
                    id: i,
                    speaker: "them".into(),
                    original: format!("Subtitle {i}"),
                    translation: format!("زیرنویس {i}"),
                    lang: "en".into(),
                    partial: false,
                },
                1.2,
            );
        }
        let entries = st.active_session_entries();
        assert_eq!(entries.len(), 260);
        let srt = live_pro::export_entries_format(&entries, "srt");
        assert!(srt.contains("Subtitle 1\n"));
        assert!(srt.contains("Subtitle 260\n"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn overlay_prefs_sanitizer_blocks_css_injection_and_clamps_bounds() {
        let evil = OverlayPrefs {
            layout_mode: "bogus".into(),
            font_size: 999,
            opacity: f32::NAN,
            glass_tint: 5.0,
            auto_hide_sec: 9999,
            original_color: "#fff;background:url(http://evil.com)".into(),
            translation_color: "#FEFCE8".into(),
            original_bg: "rgba(10, 20, 30, 0.5)".into(),
            translation_bg: "expression(alert(1))".into(),
            original_font_size: Some(2),
            translation_font_size: Some(500),
            original_opacity: Some(-5.0),
            translation_opacity: Some(2.0),
            overlay_x: Some(-999_999),
            overlay_y: Some(999_999),
            ..Default::default()
        };
        let clean = sanitize_overlay_prefs(evil);
        assert_eq!(clean.layout_mode, "rollup");
        assert_eq!(clean.font_size, 56);
        assert_eq!(clean.opacity, 0.96);
        assert_eq!(clean.glass_tint, 0.95);
        assert_eq!(clean.auto_hide_sec, 120);
        assert_eq!(clean.original_color, "");
        assert_eq!(clean.translation_color, "#fefce8");
        assert_eq!(clean.original_bg, "rgba(10, 20, 30, 0.5)");
        assert_eq!(clean.translation_bg, "");
        assert_eq!(clean.original_font_size, Some(10));
        assert_eq!(clean.translation_font_size, Some(56));
        assert_eq!(clean.original_opacity, Some(0.15));
        assert_eq!(clean.translation_opacity, Some(1.0));
        assert_eq!(clean.overlay_x, Some(-8192));
        assert_eq!(clean.overlay_y, Some(16384));
    }

    #[tokio::test]
    async fn sensitive_gets_and_lan_companion_routes_enforce_tokens() {
        let dir = std::env::temp_dir().join(format!("seavoice_p3_auth_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);

        // 1. Localhost mode: sensitive reads need daemon token; OBS live state stays open on loopback.
        let local_st = DaemonState::new(Some(dir.join("local.db")), false).unwrap();
        let local_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let local_addr = local_listener.local_addr().unwrap();
        let local_srv = tokio::spawn(async move {
            let _ = axum::serve(local_listener, build_router(local_st)).await;
        });
        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let local_tok = std::fs::read_to_string(dir.join("daemon-token.txt")).unwrap();
        for path in [
            "/api/qr",
            "/api/sessions",
            "/api/sessions/1/entries",
            "/api/search?q=hi",
            "/api/live/export?format=srt",
            "/api/vault/providers",
            "/api/diagnostics/logs",
            "/api/pipeline/config",
        ] {
            let r = client.get(format!("http://{local_addr}{path}")).send().await.unwrap();
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED, "expected 401 on local {path}");
        }
        assert_eq!(
            client.get(format!("http://{local_addr}/api/state")).send().await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .get(format!("http://{local_addr}/api/sessions"))
                .header(DAEMON_TOKEN_HEADER, local_tok.trim())
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        local_srv.abort();

        // 2. LAN mode: /api/state requires daemon token or QR room_token; /api/qr never accepts room_token.
        let lan_dir = dir.join("lan");
        let lan_st = DaemonState::new(Some(lan_dir.join("lan.db")), true).unwrap();
        let room_tok = lan_st.room_token.clone();
        let daemon_tok = lan_st.auth_token.clone();
        let lan_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let lan_addr = lan_listener.local_addr().unwrap();
        let lan_srv = tokio::spawn(async move {
            let _ = axum::serve(lan_listener, build_router(lan_st)).await;
        });
        assert_eq!(
            client.get(format!("http://{lan_addr}/api/health")).send().await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(
            client.get(format!("http://{lan_addr}/api/state")).send().await.unwrap().status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(format!("http://{lan_addr}/api/state?token={room_tok}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .get(format!("http://{lan_addr}/api/qr?token={room_tok}"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            client
                .get(format!("http://{lan_addr}/api/qr"))
                .header(DAEMON_TOKEN_HEADER, daemon_tok)
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .get(format!("http://{lan_addr}/api/hardware"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::UNAUTHORIZED
        );
        lan_srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn translation_cache_key_and_subtitle_cleaner_handle_edge_cases() {
        let g = vec![pipeline::GlossaryPair {
            source: "SeaVoice".into(),
            target: "سی‌ویس".into(),
        }];
        let k_base = live_pro::translation_cache_key(
            "lmstudio", "qwen2.5-7b", "en", "fa", "anime", "casual", "Rust", &g, "Hello",
        );
        let k_model = live_pro::translation_cache_key(
            "lmstudio", "qwen3-14b", "en", "fa", "anime", "casual", "Rust", &g, "Hello",
        );
        let k_prompt = live_pro::translation_cache_key(
            "lmstudio", "qwen2.5-7b", "en", "fa", "anime", "formal", "Rust", &g, "Hello",
        );
        let k_vocab = live_pro::translation_cache_key(
            "lmstudio", "qwen2.5-7b", "en", "fa", "anime", "casual", "Go", &g, "Hello",
        );
        assert_ne!(k_base, k_model);
        assert_ne!(k_base, k_prompt);
        assert_ne!(k_base, k_vocab);

        assert_eq!(
            live_pro::clean_subtitle_translation("Hello", "<think>hmm</think>Translation: \"سلام دنيا و كتاب\"", "fa"),
            "سلام دنیا و کتاب"
        );
        assert_eq!(
            live_pro::clean_subtitle_translation("She said \"run\"", "\"او گفت بدو\"", "fa"),
            "او گفت بدو"
        );
        assert_eq!(
            live_pro::clean_subtitle_translation("\"Run!\"", "\"بدو!\"", "fa"),
            "\"بدو!\""
        );

        let fa_sys = live_pro::build_translation_system_prompt("daily", "English", "Persian (Farsi)", None, None, &[]);
        assert!(fa_sys.contains("ZWNJ") && fa_sys.contains("ی, ک"));
        let zh_sys = live_pro::build_translation_system_prompt("daily", "English", "Chinese", None, None, &[]);
        assert!(zh_sys.contains("CJK formatting"));
        let en_sys = live_pro::build_translation_system_prompt("daily", "Persian (Farsi)", "English", None, None, &[]);
        assert!(!en_sys.contains("ZWNJ") && !en_sys.contains("CJK formatting"));
    }

    #[tokio::test]
    async fn sse_eof_without_newline_and_non_streaming_context_and_metrics_work() {
        use axum::body::{Body, Bytes};

        let captured_msgs = Arc::new(Mutex::new(Vec::<Value>::new()));
        let cap_c = captured_msgs.clone();
        let mock = Router::new()
            .route(
                "/eof/chat/completions",
                post(|| async {
                    // Intentionally omit trailing `\n` after the final SSE data frame.
                    let payload = "data: {\"choices\":[{\"delta\":{\"content\":\"ترجمه: «سلام دنيا»\"}}]}";
                    let parts: Vec<Result<Bytes, std::io::Error>> = vec![Ok(Bytes::from_static(payload.as_bytes()))];
                    Response::builder()
                        .header(header::CONTENT_TYPE, "text/event-stream")
                        .body(Body::from_stream(futures_util::stream::iter(parts)))
                        .unwrap()
                }),
            )
            .route(
                "/ctx/chat/completions",
                post(move |Json(body): Json<Value>| {
                    let cap = cap_c.clone();
                    async move {
                        if let Some(arr) = body["messages"].as_array() {
                            *cap.lock() = arr.clone();
                        }
                        Json(json!({
                            "choices": [{ "message": { "content": "Translation: \"بله، موافقم\"" } }]
                        }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        });

        let dir = std::env::temp_dir().join(format!("seavoice_live_p4_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = DaemonState::new(Some(dir.join("p4.db")), false).unwrap();

        let cred_eof: ProviderCredential = serde_json::from_value(json!({
            "provider_id": "openai-compatible",
            "api_key": "dummy",
            "base_url": format!("http://{addr}/eof"),
            "default_model": "mock"
        }))
        .unwrap();
        st.vault.set_provider(&cred_eof).unwrap();
        {
            let mut c = st.pipeline_cfg.lock();
            c.translation_provider_id = "openai-compatible".into();
            c.translation_model = "mock".into();
            c.streaming = true;
        }
        let (tr1, _, cached1) = live_pro::translate_with_streaming_and_context(
            &st, 1, "them", "Hello world", "en", "fa", &[], "",
        )
        .await
        .unwrap();
        assert!(!cached1);
        assert_eq!(tr1, "سلام دنیا");
        assert_eq!(st.translate_cache_misses.load(Ordering::Relaxed), 1);

        let (tr2, _, cached2) = live_pro::translate_with_streaming_and_context(
            &st, 2, "them", "Hello world", "en", "fa", &[], "",
        )
        .await
        .unwrap();
        assert!(cached2);
        assert_eq!(tr2, "سلام دنیا");
        assert_eq!(st.translate_cache_hits.load(Ordering::Relaxed), 1);

        // Non-streaming path must preserve full dialogue context (up to 12 turns, not capped at 6).
        let cred_ctx: ProviderCredential = serde_json::from_value(json!({
            "provider_id": "openai-compatible",
            "api_key": "dummy",
            "base_url": format!("http://{addr}/ctx"),
            "default_model": "mock"
        }))
        .unwrap();
        st.vault.set_provider(&cred_ctx).unwrap();
        {
            let mut c = st.pipeline_cfg.lock();
            c.streaming = false;
            c.context_turns = 8;
        }
        let ctx_turns: Vec<(String, String)> = (1..=8)
            .map(|i| (format!("Turn {i}"), format!("نوبت {i}")))
            .collect();
        let (tr3, _, cached3) = live_pro::translate_with_streaming_and_context(
            &st, 3, "them", "Yes, I agree", "en", "fa", &ctx_turns, "",
        )
        .await
        .unwrap();
        assert!(!cached3);
        assert_eq!(tr3, "بله، موافقم");
        // system + 8*(user+assistant) + current user = 18 messages
        assert_eq!(captured_msgs.lock().len(), 18);

        // True preset_override must switch the system prompt itself (not leak into glossary).
        let tech_req = TranslateApiReq {
            provider_id: "openai-compatible".into(),
            model: Some("mock".into()),
            base_url: None,
            api_key: None,
            text: "Deploy the patch".into(),
            source_lang: Some("en".into()),
            target_lang: "fa".into(),
            glossary: Some("SeaVoice".into()),
            publish: Some(false),
        };
        let _ = execute_translation_with_context(&st, &tech_req, None, Some("technical"))
            .await
            .unwrap();
        let sys_after = captured_msgs.lock()[0]["content"].as_str().unwrap_or("").to_string();
        assert!(sys_after.contains("technical meetings"), "expected technical system prompt, got: {sys_after}");
        assert!(!sys_after.contains("StylePreset:"), "preset leaked into glossary: {sys_after}");

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
