//! SeaVoice Live Engine Daemon:
//! - Axum HTTP + SSE server (OBS Browser Source RTL, LAN QR Companion, REST API)
//! - Real WASAPI dual-channel audio capture + live RMS/VAD telemetry SSE
//! - Real Windows DPAPI Credential Vault + OpenCode-compatible multi-provider translator
//! - Real SQLite WAL + FTS5 BM25 history & SRT/Markdown export
//! - Real AnkiConnect v6 client + Win32 Paste-at-Cursor + Local Model downloader
//! - Real read-only MCP (Model Context Protocol) JSON-RPC stdio server

pub mod features;
pub mod live_pro;
pub mod pipeline;
pub mod worker_supervisor;

use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        Path as AxumPath, Query, State,
    },
    http::{header, HeaderMap, Method, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Json,
    },
    routing::{delete, get, post},
    Router,
};
use base64::Engine;
use engine_audio::{list_audio_devices, AudioDeviceInfo, AudioTelemetry, CaptureSession, CapturedSegment};
use engine_core::{
    redact_secrets, HypothesisBuffer, LanguageConsensusLock, LruTranslationCache, MaxSpeechMode,
    SpeakerChannel,
};
use engine_local_models::{
    builtin_downloadable_catalog, DownloadProgress, InstalledModelRecord, LocalModelStore,
};
use engine_native_win::{
    bmp_to_png_bytes, capture_screen_region_bmp, default_app_rules, get_autostart_enabled,
    get_foreground_window_info, local_lan_ip, paste_text_at_cursor, pick_media_file_interactive,
    pick_screen_region_interactive, probe_local_hardware, run_windows_native_ocr_bmp,
    set_autostart_enabled, set_system_audio_ducking, AppAwareRule, GlobalHotkeyHandle,
    HardwareProfile, HoldToSpeakHandle, OcrFrameGate, ProviderCredential, SecureVault,
};
use engine_storage::{render_markdown, render_srt, SeaVoiceStore};
use futures_util::stream::Stream;
use parking_lot::Mutex;
use features::{
    load_persisted_settings, ocr_loop_status, run_vlm_ocr_and_translate, save_persisted_settings,
    start_ocr_loop, stop_ocr_loop, summarize_meeting_session, synthesize_speech_audio,
    translate_dub_cues, DubTranslateCuesReq, OcrLoopConfig, OcrLoopHandle, SpeakReq,
};
use pipeline::{process_captured_segment, PipelineConfig};
use worker_supervisor::{
    build_colab_bootstrap, discover_llama_server, probe_worker_health, provision_serverless_gpu,
    LocalLlmServerManager, LocalWorkerManager, WorkerRuntimeConfig,
};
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
use tower_http::cors::{Any, CorsLayer};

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
    pub mic: Option<CaptureSession>,
    pub active_session_id: Option<i64>,
    pub target_app: Option<String>,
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
    pub overlay_x: Option<i32>,
    #[serde(default)]
    pub overlay_y: Option<i32>,
    #[serde(default)]
    pub overlay_w: Option<u32>,
    #[serde(default)]
    pub overlay_h: Option<u32>,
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
    pub ocr_gate: Mutex<OcrFrameGate>,
    pub ocr_loop: Mutex<Option<OcrLoopHandle>>,
    pub recent: Mutex<Vec<LiveSubtitleLine>>,
    pub app_rules: Mutex<Vec<AppAwareRule>>,
    pub capture: Mutex<LiveCaptureHandles>,
    pub worker_mgr: Mutex<LocalWorkerManager>,
    pub llm_mgr: Mutex<LocalLlmServerManager>,
    pub worker_cfg: Mutex<WorkerRuntimeConfig>,
    pub transcribe: Arc<engine_transcribe::TranscribeEngine>,
    pub dictate_hotkey: Mutex<Option<GlobalHotkeyHandle>>,
    pub dictate_hold: Mutex<Option<HoldToSpeakHandle>>,
    pub dictate_active: Arc<AtomicBool>,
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
    pub worker_expected_running: AtomicBool,
    pub diagnostics_log: Mutex<VecDeque<DiagnosticEvent>>,
    pub diag_seq: AtomicU64,
    pub allow_lan: bool,
    pub port: Mutex<u16>,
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
        let (tx, _) = broadcast::channel(64);
        let (telemetry_tx, _) = broadcast::channel(64);
        let (segment_tx, _) = broadcast::channel(32);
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
            .map(|s| s.overlay.clone())
            .unwrap_or_default();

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
            ocr_gate: Mutex::new(OcrFrameGate::default()),
            ocr_loop: Mutex::new(None),
            recent: Mutex::new(Vec::new()),
            app_rules: Mutex::new(default_app_rules()),
            capture: Mutex::new(LiveCaptureHandles {
                loopback: None,
                mic: None,
                active_session_id: None,
                target_app: None,
            }),
            worker_mgr: Mutex::new(LocalWorkerManager::default()),
            llm_mgr: Mutex::new(LocalLlmServerManager::default()),
            worker_cfg: Mutex::new(init_worker),
            transcribe: Arc::new(engine_transcribe::TranscribeEngine::default()),
            dictate_hotkey: Mutex::new(None),
            dictate_hold: Mutex::new(None),
            dictate_active: Arc::new(AtomicBool::new(false)),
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
            worker_expected_running: AtomicBool::new(false),
            diagnostics_log: Mutex::new(VecDeque::with_capacity(80)),
            diag_seq: AtomicU64::new(1),
            allow_lan,
            port: Mutex::new(8787),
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
                let _ = self.store.lock().add_entry(
                    session_id,
                    unix_now(),
                    2.5,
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
}

pub fn spawn_live_pipeline(state: Arc<DaemonState>) {
    let mut rx = state.segment_tx.subscribe();
    tokio::spawn(async move {
        let mut recent_them = Vec::new();
        let mut hyp_them = HypothesisBuffer::new();
        let mut hyp_you = HypothesisBuffer::new();
        let mut lang_lock = LanguageConsensusLock::new(2);
        let context_pairs = Arc::new(Mutex::new(Vec::<(String, String)>::new()));
        let translate_sem = Arc::new(tokio::sync::Semaphore::new(3));
        let mut seen_gen = state.live_reset_gen.load(Ordering::Relaxed);
        let mut last_src = state.pipeline_cfg.lock().asr_language.clone();
        loop {
            match rx.recv().await {
                Ok(seg) => {
                    let cur_gen = state.live_reset_gen.load(Ordering::Relaxed);
                    let cur_src = state.pipeline_cfg.lock().asr_language.clone();
                    if cur_gen != seen_gen || cur_src != last_src {
                        seen_gen = cur_gen;
                        last_src = cur_src;
                        lang_lock.reset();
                        context_pairs.lock().clear();
                        recent_them.clear();
                        hyp_them = HypothesisBuffer::new();
                        hyp_you = HypothesisBuffer::new();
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
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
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

pub fn host_allowed(host: Option<&str>, allow_lan: bool) -> bool {
    let Some(raw) = host else { return false };
    let name = raw.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
    if matches!(name.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1") {
        return true;
    }
    if allow_lan {
        if let Ok(ip) = name.parse::<std::net::IpAddr>() {
            return match ip {
                std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback(),
                std::net::IpAddr::V6(v6) => v6.is_loopback(),
            };
        }
    }
    false
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

const OBS_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>SeaVoice OBS Subtitles & Companion</title>
<style>
  html, body { margin: 0; padding: 0; background: transparent; overflow: hidden;
    font-family: "Vazirmatn", "Segoe UI", system-ui, sans-serif; }
  #subs { position: fixed; inset: auto 24px 24px 24px; display: flex; flex-direction: column; gap: 8px; }
  .line { padding: 10px 16px; border-radius: 14px; background: rgba(23,21,18,0.74);
    border: 1px solid rgba(174,233,224,0.38); color: #f8fafc; text-shadow: 0 2px 6px rgba(0,0,0,0.65); }
  .orig { font-size: 16px; opacity: 0.86; unicode-bidi: plaintext; }
  .trans { font-size: 24px; font-weight: 700; color: #d7f8f2; unicode-bidi: plaintext; margin-top: 3px; }
</style>
</head>
<body>
<div id="subs"></div>
<script>
const root = document.getElementById("subs");
const items = [];
function esc(s){ return String(s||"").replace(/[&<>]/g, c=>({"&":"&amp;","<":"&lt;",">":"&gt;"}[c])); }
function render() {
  root.innerHTML = items.slice(-3).map(it =>
    `<div class="line"><div class="orig" dir="auto">${esc(it.original)}</div><div class="trans" dir="auto">${esc(it.translation)}</div></div>`
  ).join("");
}
fetch("/api/state").then(r => r.json()).then(d => { items.push(...(d.lines || [])); render(); });
const es = new EventSource("/api/events");
es.onmessage = (e) => {
  const it = JSON.parse(e.data);
  const idx = items.findIndex(x => x.id === it.id);
  if (idx >= 0) items[idx] = it; else items.push(it);
  render();
};
</script>
</body>
</html>"#;

fn check_host(headers: &HeaderMap, allow_lan: bool) -> Result<(), StatusCode> {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    if host_allowed(host, allow_lan) {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

async fn obs_page(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Html(OBS_HTML).into_response()
}

async fn api_health(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(json!({ "ok": true, "service": "seavoice-daemon", "version": env!("CARGO_PKG_VERSION") }))
        .into_response()
}

async fn api_hardware(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if let Some((at, cached)) = st.hardware_cache.lock().clone() {
        if at.elapsed() < Duration::from_secs(30) {
            return Json(cached).into_response();
        }
    }
    let hw = tokio::task::spawn_blocking(probe_local_hardware)
        .await
        .unwrap_or_else(|_| probe_local_hardware());
    *st.hardware_cache.lock() = Some((Instant::now(), hw.clone()));
    Json(hw).into_response()
}

async fn api_devices(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if let Some((at, cached)) = st.devices_cache.lock().clone() {
        if at.elapsed() < Duration::from_secs(15) {
            return Json(json!({ "devices": cached })).into_response();
        }
    }
    let devices = tokio::task::spawn_blocking(list_audio_devices)
        .await
        .unwrap_or_default();
    *st.devices_cache.lock() = Some((Instant::now(), devices.clone()));
    Json(json!({ "devices": devices })).into_response()
}

async fn api_active_app(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let rules = st.app_rules.lock().clone();
    Json(get_foreground_window_info(&rules)).into_response()
}

async fn api_qr(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let ip = local_lan_ip();
    let port = *st.port.lock();
    let url = format!("http://{ip}:{port}/");
    let svg_markup = QrCode::new(url.as_bytes())
        .map(|code| {
            code.render::<svg::Color>()
                .min_dimensions(164, 164)
                .dark_color(svg::Color("#0d5957"))
                .light_color(svg::Color("transparent"))
                .build()
        })
        .unwrap_or_default();
    Json(json!({ "url": url, "svg": svg_markup })).into_response()
}

// ── Live WASAPI Audio Start / Stop / Telemetry ──

#[derive(Deserialize)]
struct LiveStartReq {
    loopback_device: Option<String>,
    mic_device: Option<String>,
    include_mic: Option<bool>,
    energy_threshold: Option<f32>,
    vad_mode: Option<String>,
    mode: Option<String>,
    target_app: Option<String>,
}

async fn api_live_start(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<LiveStartReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let mut cap = st.capture.lock();
    if let Some(mut old) = cap.loopback.take() {
        old.stop();
    }
    if let Some(mut old) = cap.mic.take() {
        old.stop();
    }

    let thresh = req.energy_threshold.unwrap_or(0.006);
    let vad_mode = if req.vad_mode.as_deref() == Some("fixed") {
        MaxSpeechMode::Fixed
    } else {
        MaxSpeechMode::Auto
    };

    let loopback_res = CaptureSession::start(
        req.loopback_device,
        SpeakerChannel::Them,
        thresh,
        vad_mode,
        st.telemetry_tx.clone(),
        st.segment_tx.clone(),
    );
    let mut warnings = Vec::new();
    match loopback_res {
        Ok(sess) => cap.loopback = Some(sess),
        Err(e) => warnings.push(format!("loopback: {e}")),
    }

    if req.include_mic.unwrap_or(false) {
        match CaptureSession::start(
            req.mic_device,
            SpeakerChannel::You,
            thresh,
            vad_mode,
            st.telemetry_tx.clone(),
            st.segment_tx.clone(),
        ) {
            Ok(sess) => cap.mic = Some(sess),
            Err(e) => warnings.push(format!("mic: {e}")),
        }
    }

    let mode = req.mode.unwrap_or_else(|| "live".into());
    if let Ok(sid) = st.store.lock().new_session("Live Session", &mode, unix_now()) {
        cap.active_session_id = Some(sid);
    }
    cap.target_app = req
        .target_app
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "all");

    let running = cap.loopback.is_some() || cap.mic.is_some();
    Json(json!({
        "running": running,
        "loopback_active": cap.loopback.is_some(),
        "mic_active": cap.mic.is_some(),
        "session_id": cap.active_session_id,
        "target_app": cap.target_app,
        "warnings": warnings,
    }))
    .into_response()
}

async fn api_live_stop(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    {
        let mut cap = st.capture.lock();
        if let Some(mut old) = cap.loopback.take() {
            old.stop();
        }
        if let Some(mut old) = cap.mic.take() {
            old.stop();
        }
        cap.target_app = None;
        if let Some(sid) = cap.active_session_id.take() {
            let _ = st.store.lock().end_session(sid, unix_now());
        }
    }
    let saved_path = if !st.pipeline_cfg.lock().privacy_mode {
        let lines = st.recent.lock().clone();
        live_pro::save_live_session_bundle(&st.data_dir, &lines)
    } else {
        None
    };
    Json(json!({ "running": false, "transcript_saved": saved_path })).into_response()
}

async fn api_live_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let cap = st.capture.lock();
    Json(json!({
        "running": cap.loopback.is_some() || cap.mic.is_some(),
        "loopback_active": cap.loopback.is_some(),
        "mic_active": cap.mic.is_some(),
        "session_id": cap.active_session_id,
        "target_app": cap.target_app,
    }))
    .into_response()
}

async fn api_telemetry(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let rx = st.telemetry_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(tel) => serde_json::to_string(&tel)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(10))))
}

// ── Live Subtitles & SQLite Persistence ──

async fn api_state(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let lines = st.recent.lock().clone();
    Json(json!({ "lines": lines })).into_response()
}

async fn api_publish(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(line): Json<LiveSubtitleLine>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    st.record_and_broadcast(line);
    StatusCode::ACCEPTED.into_response()
}

async fn api_events(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let rx = st.tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(line) => serde_json::to_string(&line)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

// ── SQLite FTS5 BM25 Sessions & Export ──

#[derive(Deserialize)]
struct SearchParams {
    q: String,
    limit: Option<usize>,
}

#[derive(Deserialize)]
struct ExportParams {
    format: Option<String>,
}

async fn api_sessions(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let sessions = st.store.lock().list_sessions(50).unwrap_or_default();
    Json(json!({ "sessions": sessions })).into_response()
}

async fn api_session_export(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(p): Query<ExportParams>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let store = st.store.lock();
    let entries = store.get_entries(id).unwrap_or_default();
    let chapters = store.get_chapters(id).unwrap_or_default();
    let fmt = p.format.unwrap_or_else(|| "md".into());
    let content = if fmt.eq_ignore_ascii_case("srt") {
        render_srt(&entries)
    } else {
        render_markdown(&format!("Session #{id}"), &entries, &chapters)
    };
    Json(json!({ "session_id": id, "format": fmt, "content": content })).into_response()
}

async fn api_search(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(p): Query<SearchParams>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let hits = st
        .store
        .lock()
        .search_bm25(&p.q, p.limit.unwrap_or(25))
        .unwrap_or_default();
    Json(json!({ "hits": hits })).into_response()
}

async fn api_app_rules(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(json!({ "rules": st.app_rules.lock().clone() })).into_response()
}

// ── Windows DPAPI Credential Vault (OpenCode Multi-Provider) ──

async fn api_vault_list(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let ids = st.vault.list_connected_ids().unwrap_or_default();
    Json(json!({ "connected": ids })).into_response()
}

async fn api_vault_connect(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(cred): Json<ProviderCredential>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.vault.set_provider(&cred) {
        Ok(()) => Json(json!({ "ok": true, "provider_id": cred.provider_id })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": redact_secrets(&e.to_string()) })),
        )
            .into_response(),
    }
}

async fn api_vault_delete(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let removed = st.vault.remove_provider(&id).unwrap_or(false);
    Json(json!({ "ok": true, "removed": removed })).into_response()
}

// ── Live Multi-Provider Translator & Dictate Paste-at-Cursor ──

#[derive(Deserialize)]
struct TranslateApiReq {
    provider_id: String,
    model: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    text: String,
    source_lang: Option<String>,
    target_lang: String,
    glossary: Option<String>,
    publish: Option<bool>,
}

pub(crate) fn default_base_url(provider_id: &str) -> &'static str {
    match provider_id {
        "lmstudio" => "http://127.0.0.1:1234/v1",
        "ollama" => "http://127.0.0.1:11434/v1",
        "local-gguf" => "http://127.0.0.1:8080/v1",
        "openai" => "https://api.openai.com/v1",
        "anthropic" | "anthropic-compatible" => "https://api.anthropic.com/v1",
        "google" => "https://generativelanguage.googleapis.com/v1beta/openai",
        "deepseek" => "https://api.deepseek.com/v1",
        "openrouter" => "https://openrouter.ai/api/v1",
        "groq" => "https://api.groq.com/openai/v1",
        "xai" => "https://api.x.ai/v1",
        "mistral" => "https://api.mistral.ai/v1",
        "alibaba" => "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        "moonshot" => "https://api.moonshot.ai/v1",
        "cerebras" => "https://api.cerebras.ai/v1",
        "fireworks" => "https://api.fireworks.ai/inference/v1",
        "togetherai" => "https://api.together.xyz/v1",
        "deepinfra" => "https://api.deepinfra.com/v1/openai",
        _ => "http://127.0.0.1:1234/v1",
    }
}

pub(crate) fn is_loopback_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.contains("://127.0.0.1")
        || lower.contains("://localhost")
        || lower.contains("://[::1]")
}

pub(crate) fn strip_thinking_tags(text: &str) -> String {
    let mut out = text.trim().to_string();
    while let Some(start) = out.find("<think>") {
        if let Some(end_rel) = out[start..].find("</think>") {
            let end = start + end_rel + "</think>".len();
            out.replace_range(start..end, "");
        } else {
            out.truncate(start);
            break;
        }
    }
    out.trim().to_string()
}

pub(crate) fn human_lang_name(code: &str) -> &str {
    match code.trim().to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-tw" | "chinese" => "Chinese",
        "en" | "en-us" | "en-gb" | "english" => "English",
        "fa" | "persian" | "farsi" => "Persian (Farsi)",
        "ja" | "jp" | "japanese" => "Japanese",
        "ko" | "korean" => "Korean",
        "de" | "german" => "German",
        "fr" | "french" => "French",
        "es" | "spanish" => "Spanish",
        "ar" | "arabic" => "Arabic",
        "ru" | "russian" => "Russian",
        "tr" | "turkish" => "Turkish",
        "auto" | "" => "the detected source language",
        _ => code.trim(),
    }
}

async fn execute_translation(st: &DaemonState, req: &TranslateApiReq) -> Result<String, String> {
    let stored = st.vault.get_provider(&req.provider_id).ok().flatten();
    let api_key = req
        .api_key
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| stored.as_ref().map(|c| c.api_key.clone()))
        .unwrap_or_default();
    let local_llm_url = if req.provider_id == "local-gguf" {
        st.llm_mgr.lock().base_url()
    } else {
        None
    };
    let base_url = req
        .base_url
        .clone()
        .filter(|s| !s.is_empty())
        .or(local_llm_url)
        .or_else(|| stored.as_ref().and_then(|c| c.base_url.clone()))
        .unwrap_or_else(|| default_base_url(&req.provider_id).to_string());
    let model = req
        .model
        .clone()
        .filter(|s| !s.is_empty())
        .or_else(|| stored.as_ref().and_then(|c| c.default_model.clone()))
        .unwrap_or_else(|| "deepseek-flash".into());

    let src_name = human_lang_name(req.source_lang.as_deref().unwrap_or("auto"));
    let tgt_name = human_lang_name(&req.target_lang);
    let (preset, custom_p) = {
        let c = st.pipeline_cfg.lock();
        (c.prompt_preset.clone(), c.custom_prompt.clone())
    };
    let sys = live_pro::build_translation_system_prompt(
        &preset,
        src_name,
        tgt_name,
        req.glossary.as_deref(),
        Some(&custom_p),
    );

    let base = base_url.trim_end_matches('/');
    if matches!(req.provider_id.as_str(), "anthropic" | "anthropic-compatible") {
        let resp = st
            .http
            .post(format!("{base}/messages"))
            .header("x-api-key", &api_key)
            .header("anthropic-version", "2023-06-01")
            .json(&json!({
                "model": model,
                "max_tokens": 512,
                "system": sys,
                "messages": [{ "role": "user", "content": req.text }]
            }))
            .send()
            .await
            .map_err(|e| redact_secrets(&e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("HTTP {status}: {}", redact_secrets(&body)));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        return Ok(v["content"][0]["text"].as_str().unwrap_or("").trim().to_string());
    }

    let m_low = model.to_lowercase();
    let is_gpt5 = m_low.starts_with("gpt-5") || m_low.starts_with("o1") || m_low.starts_with("o3") || m_low.starts_with("o4");
    let mut body = json!({
        "model": model,
        "messages": [
            { "role": "system", "content": sys },
            { "role": "user", "content": req.text }
        ]
    });
    if is_gpt5 {
        body["max_completion_tokens"] = json!(512);
        if m_low.contains("mini") || m_low.contains("nano") {
            body["reasoning_effort"] = json!("minimal");
        } else if !m_low.starts_with('o') {
            body["reasoning_effort"] = json!("none");
        }
    } else {
        body["max_tokens"] = json!(512);
        body["temperature"] = json!(0.25);
    }

    let client = if is_loopback_url(base) {
        &st.local_http
    } else {
        &st.http
    };
    let mut builder = client.post(format!("{base}/chat/completions")).json(&body);
    if !api_key.is_empty() {
        builder = builder.bearer_auth(&api_key);
    } else if matches!(req.provider_id.as_str(), "lmstudio" | "ollama" | "local-gguf") {
        builder = builder.bearer_auth("lm-studio");
    }
    let resp = match builder.send().await {
        Ok(r) => r,
        Err(_first_err) if req.provider_id == "lmstudio" => {
            // Headless auto-recovery: start LM Studio server & load model automatically
            ensure_lmstudio_ready_and_loaded(st, base, &model).await?;
            let mut retry = client.post(format!("{base}/chat/completions")).json(&body);
            if !api_key.is_empty() {
                retry = retry.bearer_auth(&api_key);
            } else {
                retry = retry.bearer_auth("lm-studio");
            }
            retry
                .send()
                .await
                .map_err(|e| redact_secrets(&e.to_string()))?
        }
        Err(e) => return Err(redact_secrets(&e.to_string())),
    };
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {}", redact_secrets(&body)));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    let raw = v["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("");
    Ok(strip_thinking_tags(raw))
}

async fn api_translate(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<TranslateApiReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match execute_translation(&st, &req).await {
        Ok(translated) => {
            if req.publish.unwrap_or(false) {
                let line = LiveSubtitleLine {
                    id: (unix_now() * 1000.0) as u64,
                    speaker: "them".into(),
                    original: req.text.clone(),
                    translation: translated.clone(),
                    lang: req.source_lang.clone().unwrap_or_else(|| "auto".into()),
                    partial: false,
                };
                let _ = st.tx.send(line);
            }
            Json(json!({ "ok": true, "translation": translated })).into_response()
        }
        Err(err) => (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": err }))).into_response(),
    }
}

#[derive(Deserialize)]
struct DictatePasteReq {
    text: String,
    translate: Option<bool>,
    provider_id: Option<String>,
    target_lang: Option<String>,
}

async fn api_dictate_paste(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<DictatePasteReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let mut final_text = req.text.clone();
    let fg = get_foreground_window_info(&st.app_rules.lock().clone());
    let mut eff_target = req.target_lang.unwrap_or_else(|| "en".into());
    let mut eff_glossary = st.pipeline_cfg.lock().vocabulary.clone();
    let mut matched_rule_name: Option<String> = None;
    if let Some(rule) = fg.matched_rule {
        matched_rule_name = Some(format!("{} ({})", fg.process_name, rule.prompt_preset));
        if eff_target == "auto" && !rule.target_lang.is_empty() && rule.target_lang != "same" {
            eff_target = rule.target_lang;
        }
        eff_glossary = format!("{eff_glossary} | AppTone: {}", rule.prompt_preset);
    }
    if req.translate.unwrap_or(false) {
        let pipe_prov = st.pipeline_cfg.lock().translation_provider_id.clone();
        let tr_req = TranslateApiReq {
            provider_id: req.provider_id.unwrap_or(pipe_prov),
            model: None,
            base_url: None,
            api_key: None,
            text: req.text,
            source_lang: Some("auto".into()),
            target_lang: eff_target,
            glossary: Some(eff_glossary),
            publish: Some(false),
        };
        if let Ok(tr) = execute_translation(&st, &tr_req).await {
            if !tr.is_empty() {
                final_text = tr;
            }
        }
    }
    match paste_text_at_cursor(&final_text) {
        Ok(()) => Json(json!({ "ok": true, "pasted": final_text, "app_rule": matched_rule_name })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

// ── Real AnkiConnect v6 Endpoints ──

#[derive(Deserialize)]
struct AnkiReq {
    url: Option<String>,
    deck: Option<String>,
    model: Option<String>,
    original: Option<String>,
    translation: Option<String>,
}

async fn api_anki_test(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AnkiReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let url = req.url.unwrap_or_else(|| "http://127.0.0.1:8765".into());
    match st
        .http
        .post(&url)
        .json(&json!({ "action": "version", "version": 6 }))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or_default();
            Json(json!({ "ok": true, "version": v["result"] })).into_response()
        }
        Ok(r) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": format!("HTTP {}", r.status()) })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_anki_add(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AnkiReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let url = req.url.unwrap_or_else(|| "http://127.0.0.1:8765".into());
    let deck = req.deck.unwrap_or_else(|| "Default".into());
    let model = req.model.unwrap_or_else(|| "Basic".into());
    let front = req.original.unwrap_or_default();
    let back = req.translation.unwrap_or_default();
    let payload = json!({
        "action": "addNote",
        "version": 6,
        "params": {
            "note": {
                "deckName": deck,
                "modelName": model,
                "fields": { "Front": front, "Back": back },
                "tags": ["seavoice"]
            }
        }
    });
    match st.http.post(&url).json(&payload).send().await {
        Ok(r) => {
            let v: Value = r.json().await.unwrap_or_default();
            if v["error"].is_null() {
                Json(json!({ "ok": true, "note_id": v["result"] })).into_response()
            } else {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": v["error"] })),
                )
                    .into_response()
            }
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

// ── Pipeline Config, Local Model Downloads (SSE), & Real Windows Screen OCR ──

async fn api_pipeline_get(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(st.pipeline_cfg.lock().clone()).into_response()
}

async fn api_pipeline_set(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(cfg): Json<PipelineConfig>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    *st.pipeline_cfg.lock() = cfg.clone();
    save_persisted_settings(&st);
    Json(json!({ "ok": true, "config": cfg })).into_response()
}

async fn api_models_catalog(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let manifest = st.models.load_manifest().unwrap_or_default();
    let entries: Vec<Value> = builtin_downloadable_catalog()
        .into_iter()
        .map(|entry| {
            let installed = manifest.models.contains_key(&entry.id);
            json!({
                "id": entry.id,
                "name": entry.name,
                "category": entry.category,
                "runtime": entry.runtime,
                "quant": entry.quant,
                "size_bytes": entry.size_bytes,
                "installed": installed,
            })
        })
        .collect();
    Json(json!({ "models": entries })).into_response()
}

#[derive(Deserialize)]
struct ModelDownloadReq {
    model_id: String,
    custom_sources: Option<Vec<String>>,
}

async fn api_models_download(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<ModelDownloadReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let Some(spec) = builtin_downloadable_catalog()
        .into_iter()
        .find(|m| m.id == req.model_id)
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("Unknown model id: {}", req.model_id) })),
        )
            .into_response();
    };

    let cancel = Arc::new(AtomicBool::new(false));
    st.download_cancels
        .lock()
        .insert(spec.id.clone(), cancel.clone());
    let sources = req.custom_sources.unwrap_or(spec.sources);
    let st_bg = st.clone();

    tokio::spawn(async move {
        let res = st_bg
            .models
            .download_verified(
                &spec.id,
                &sources,
                &spec.filename,
                spec.sha256.as_deref(),
                Some(&st_bg.download_tx),
                Some(&cancel),
            )
            .await;
        if let Ok((path, digest, size)) = res {
            let _ = st_bg.models.record_installed(InstalledModelRecord {
                id: spec.id.clone(),
                category: spec.category,
                runtime: spec.runtime,
                quant: spec.quant,
                file_path: path.to_string_lossy().into_owned(),
                sha256: digest,
                size_bytes: size,
            });
        }
        st_bg.download_cancels.lock().remove(&spec.id);
    });

    Json(json!({ "ok": true, "started": req.model_id })).into_response()
}

async fn api_models_cancel(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let found = if let Some(flag) = st.download_cancels.lock().get(&id) {
        flag.store(true, Ordering::SeqCst);
        true
    } else {
        false
    };
    Json(json!({ "ok": true, "cancelled": found })).into_response()
}

async fn api_models_progress(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let rx = st.download_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(p) => serde_json::to_string(&p)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[derive(Deserialize)]
struct OcrRegionReq {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    engine: Option<String>, // "windows-ocr" | "rapidocr" | "vlm"
    multimodal_context: Option<bool>,
    source_lang: Option<String>,
    target_lang: Option<String>,
    translate: Option<bool>,
    force: Option<bool>,
}

async fn api_ocr_pick_region(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let res = tokio::task::spawn_blocking(pick_screen_region_interactive)
        .await
        .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())));
    match res {
        Ok(Some((x, y, width, height))) => {
            Json(json!({ "ok": true, "picked": true, "x": x, "y": y, "width": width, "height": height }))
                .into_response()
        }
        Ok(None) => Json(json!({ "ok": true, "picked": false })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_ocr_region(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<OcrRegionReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let t0 = Instant::now();
    let bmp = match capture_screen_region_bmp(req.x, req.y, req.width, req.height) {
        Ok(b) => b,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response();
        }
    };

    let changed = req.force.unwrap_or(false) || st.ocr_gate.lock().should_run_ocr(&bmp);
    if !changed {
        return Json(json!({
            "ok": true,
            "changed": false,
            "ocr_text": "",
            "translation": "",
            "elapsed_ms": t0.elapsed().as_millis()
        }))
        .into_response();
    }

    let engine = req.engine.as_deref().unwrap_or("windows-ocr");
    let target = req
        .target_lang
        .clone()
        .unwrap_or_else(|| st.pipeline_cfg.lock().target_language.clone());

    if engine == "rapidocr" {
        let png = match bmp_to_png_bytes(&bmp) {
            Ok(p) => p,
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                )
                    .into_response();
            }
        };
        let cfg = st.worker_cfg.lock().clone();
        let b64 = base64::engine::general_purpose::STANDARD.encode(&png);
        let mut req_b = st
            .http
            .post(format!("{}/jobs", cfg.endpoint_url.trim_end_matches('/')))
            .timeout(Duration::from_secs(30))
            .json(&json!({
                "kind": "rapidocr",
                "modelId": "rapidocr-onnx",
                "params": { "image_b64": b64 }
            }));
        if !cfg.auth_token.is_empty() {
            req_b = req_b.bearer_auth(&cfg.auth_token);
        }
        match req_b.send().await {
            Ok(r) if r.status().is_success() => {
                let body: Value = r.json().await.unwrap_or_default();
                let ocr_text = body["outputs"]["ocr_text"].as_str().unwrap_or("").to_string();
                let mut translation = String::new();
                if req.translate.unwrap_or(true) && !ocr_text.trim().is_empty() {
                    let pcfg = st.pipeline_cfg.lock().clone();
                    let tr_req = TranslateApiReq {
                        provider_id: pcfg.translation_provider_id,
                        model: Some(pcfg.translation_model),
                        base_url: None,
                        api_key: None,
                        text: ocr_text.clone(),
                        source_lang: req.source_lang.clone(),
                        target_lang: target,
                        glossary: Some(pcfg.vocabulary),
                        publish: Some(false),
                    };
                    if let Ok(tr) = execute_translation(&st, &tr_req).await {
                        translation = tr;
                    }
                }
                return Json(json!({
                    "ok": true,
                    "changed": true,
                    "engine": "rapidocr-onnx",
                    "ocr_text": ocr_text,
                    "translation": translation,
                    "elapsed_ms": t0.elapsed().as_millis()
                }))
                .into_response();
            }
            _ => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "engine": "rapidocr-onnx", "error": "Start Local GPU Worker to run RapidOCR ONNX" })),
                )
                    .into_response();
            }
        }
    }

    if engine == "vlm" || req.multimodal_context.unwrap_or(false) && engine != "windows-ocr" {
        match bmp_to_png_bytes(&bmp) {
            Ok(png) => {
                match run_vlm_ocr_and_translate(&st, &png, &target, req.translate.unwrap_or(true), None).await {
                    Ok((ocr_text, translation)) => {
                        return Json(json!({
                            "ok": true,
                            "changed": true,
                            "engine": "vlm",
                            "ocr_text": ocr_text,
                            "translation": translation,
                            "elapsed_ms": t0.elapsed().as_millis()
                        }))
                        .into_response();
                    }
                    Err(e) => {
                        return (
                            StatusCode::BAD_GATEWAY,
                            Json(json!({ "ok": false, "engine": "vlm", "error": e })),
                        )
                            .into_response();
                    }
                }
            }
            Err(e) => {
                return (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    Json(json!({ "ok": false, "error": e.to_string() })),
                )
                    .into_response();
            }
        }
    }

    let lang_opt = req.source_lang.clone();
    let ocr_res =
        tokio::task::spawn_blocking(move || run_windows_native_ocr_bmp(&bmp, lang_opt.as_deref()))
            .await
            .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())));

    let ocr_text = match ocr_res {
        Ok(txt) => txt,
        Err(e) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(json!({ "ok": false, "error": e.to_string() })),
            )
                .into_response();
        }
    };

    let mut translation = String::new();
    if req.translate.unwrap_or(true) && !ocr_text.trim().is_empty() {
        let cfg = st.pipeline_cfg.lock().clone();
        let tr_req = TranslateApiReq {
            provider_id: cfg.translation_provider_id,
            model: Some(cfg.translation_model),
            base_url: None,
            api_key: None,
            text: ocr_text.clone(),
            source_lang: req.source_lang.clone(),
            target_lang: target,
            glossary: Some(cfg.vocabulary),
            publish: Some(false),
        };
        if let Ok(tr) = execute_translation(&st, &tr_req).await {
            translation = tr;
        }
    }

    Json(json!({
        "ok": true,
        "changed": true,
        "engine": engine,
        "ocr_text": ocr_text,
        "translation": translation,
        "elapsed_ms": t0.elapsed().as_millis()
    }))
    .into_response()
}

// ── Local Models Manifest & GPU Worker Proxy ──

async fn api_models_installed(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let manifest = st.models.load_manifest().unwrap_or_default();
    Json(manifest).into_response()
}

// ── Local & Cloud GPU Worker Supervisor + Global Hotkey Dictation ──

async fn api_worker_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let eng_status = st.transcribe.status();
    let cfg = st.worker_cfg.lock().clone();
    let hw = st
        .hardware_cache
        .lock()
        .as_ref()
        .map(|(_, h)| h.clone())
        .unwrap_or_else(probe_local_hardware);
    let loaded_models: Vec<String> = eng_status
        .model_id
        .clone()
        .into_iter()
        .collect();
    let health = json!({
        "ok": true,
        "engine": "transcribe.cpp (pure Rust)",
        "gpu_name": if eng_status.is_gpu { eng_status.device_name.clone() } else { format!("{} · {}", eng_status.device_name, hw.gpu_name) },
        "vram_total_mb": hw.vram_total_mb,
        "vram_free_mb": hw.vram_free_mb,
        "vram_used_mb": hw.vram_total_mb.saturating_sub(hw.vram_free_mb),
        "backend": eng_status.backend,
        "is_gpu": eng_status.is_gpu,
        "vad_loaded": eng_status.vad_loaded,
        "asr_backends": ["transcribe-cpp", "silero-vad-v6.2"],
        "loaded_models": loaded_models,
        "last_error": eng_status.last_error,
        "load_ms": eng_status.load_ms,
    });
    Json(json!({
        "ok": true,
        "local_running": true,
        "engine": "transcribe.cpp (pure Rust)",
        "local_pid": std::process::id(),
        "local_port": Value::Null,
        "python_path": Value::Null,
        "backend": eng_status.backend,
        "vad_loaded": eng_status.vad_loaded,
        "endpoint_url": "in-process://transcribe.cpp",
        "budget_cap_usd": cfg.budget_cap_usd,
        "idle_shutdown_min": cfg.idle_shutdown_min,
        "reachable": true,
        "health": health,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
struct WorkerStartReq {
    port: Option<u16>,
}

async fn api_worker_start(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<WorkerStartReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let preferred_port = body.and_then(|b| b.0.port);
    let started = {
        let mut mgr = st.worker_mgr.lock();
        mgr.start(preferred_port)
    };
    let (port, token, python) = match started {
        Ok(res) => res,
        Err(e) => {
            return (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({ "ok": false, "error": e })))
                .into_response()
        }
    };
    let url = format!("http://127.0.0.1:{port}");
    {
        let mut cfg = st.worker_cfg.lock();
        cfg.backend = "local".into();
        cfg.endpoint_url = url.clone();
        cfg.auth_token = token.clone();
    }
    {
        st.pipeline_cfg.lock().worker_url = url.clone();
    }
    st.worker_expected_running.store(true, Ordering::Relaxed);
    *st.worker_health_cache.lock() = None;

    // Poll /health for up to 6 seconds until the supervised Python CUDA worker is ready
    let mut health = None;
    for _ in 0..30 {
        if let Some(h) = probe_worker_health(&st.http, &url, &token).await {
            health = Some(h);
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    *st.worker_health_cache.lock() = Some((Instant::now(), url.clone(), health.clone()));

    Json(json!({
        "ok": health.is_some(),
        "endpoint_url": url,
        "port": port,
        "python_path": python.to_string_lossy(),
        "health": health,
    }))
    .into_response()
}

async fn api_worker_stop(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let cfg = st.worker_cfg.lock().clone();
    st.worker_expected_running.store(false, Ordering::Relaxed);
    let stopped_local = st.worker_mgr.lock().stop();
    *st.worker_health_cache.lock() = None;
    if !stopped_local && cfg.backend != "local" && !cfg.endpoint_url.is_empty() {
        let mut req = st
            .http
            .post(format!("{}/shutdown", cfg.endpoint_url.trim_end_matches('/')))
            .timeout(Duration::from_secs(3));
        if !cfg.auth_token.is_empty() {
            req = req.bearer_auth(&cfg.auth_token);
        }
        let _ = req.send().await;
    }
    Json(json!({ "ok": true, "stopped_local": stopped_local })).into_response()
}

#[derive(Deserialize)]
struct WorkerConnectReq {
    backend: String,
    endpoint_url: String,
    auth_token: Option<String>,
    budget_cap_usd: Option<f32>,
    idle_shutdown_min: Option<u32>,
}

async fn api_worker_connect(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<WorkerConnectReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let url = req.endpoint_url.trim().trim_end_matches('/').to_string();
    let token = req.auth_token.unwrap_or_default();
    {
        let mut cfg = st.worker_cfg.lock();
        cfg.backend = req.backend.clone();
        if !url.is_empty() {
            cfg.endpoint_url = url.clone();
        }
        cfg.auth_token = token.clone();
        if let Some(cap) = req.budget_cap_usd {
            cfg.budget_cap_usd = cap;
        }
        if let Some(idle) = req.idle_shutdown_min {
            cfg.idle_shutdown_min = idle;
        }
    }
    if !url.is_empty() {
        st.pipeline_cfg.lock().worker_url = url.clone();
    }
    save_persisted_settings(&st);
    *st.worker_health_cache.lock() = None;
    let health = if url.is_empty() {
        None
    } else {
        let h = probe_worker_health(&st.http, &url, &token).await;
        *st.worker_health_cache.lock() = Some((Instant::now(), url.clone(), h.clone()));
        h
    };
    Json(json!({
        "ok": true,
        "reachable": health.is_some(),
        "endpoint_url": url,
        "health": health,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
struct ColabQuery {
    idle_min: Option<u32>,
}

async fn api_worker_colab_bootstrap(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<ColabQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let idle = q.idle_min.unwrap_or_else(|| st.worker_cfg.lock().idle_shutdown_min);
    Json(build_colab_bootstrap(idle)).into_response()
}

async fn api_dictate_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let tap_armed = st.dictate_hotkey.lock().is_some();
    let hold_label = st
        .dictate_hold
        .lock()
        .as_ref()
        .map(|h| h.trigger_label.clone());
    let armed = tap_armed || hold_label.is_some();
    let mode = if hold_label.is_some() { "hold" } else { "tap" };
    let shortcut = hold_label.unwrap_or_else(|| "Ctrl + Alt + Space".into());
    let active = st.dictate_active.load(Ordering::Relaxed);
    let paste_on_you = st.pipeline_cfg.lock().dictate_paste_on_you;
    Json(json!({
        "ok": true,
        "hotkey_armed": armed,
        "mode": mode,
        "shortcut": shortcut,
        "dictating": active,
        "paste_on_you": paste_on_you,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
struct HotkeyToggleReq {
    enable: Option<bool>,
    mode: Option<String>, // "hold" | "tap"
    middle_mouse: Option<bool>,
}

async fn api_dictate_hotkey_toggle(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<HotkeyToggleReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let req = body.map(|b| b.0).unwrap_or_default();
    let currently_armed = st.dictate_hotkey.lock().is_some() || st.dictate_hold.lock().is_some();
    let want_enable = req.enable.unwrap_or(!currently_armed);

    // Always clear any previous listener first
    if let Some(mut h) = st.dictate_hotkey.lock().take() {
        h.stop();
    }
    if let Some(mut h) = st.dictate_hold.lock().take() {
        h.stop();
    }
    st.dictate_active.store(false, Ordering::Relaxed);

    if !want_enable {
        return Json(json!({ "ok": true, "hotkey_armed": false, "shortcut": "Ctrl + Alt + Space" }))
            .into_response();
    }

    let mode = req.mode.unwrap_or_else(|| "hold".into());
    if mode == "hold" {
        let weak_press = Arc::downgrade(&st);
        let weak_rel = Arc::downgrade(&st);
        let on_press = Arc::new(move || {
            let Some(state) = weak_press.upgrade() else {
                return;
            };
            state.dictate_active.store(true, Ordering::SeqCst);
            state.pipeline_cfg.lock().dictate_paste_on_you = true;
            let mut cap = state.capture.lock();
            if cap.mic.is_none() {
                if let Ok(sess) = CaptureSession::start(
                    None,
                    SpeakerChannel::You,
                    0.015,
                    MaxSpeechMode::Auto,
                    state.telemetry_tx.clone(),
                    state.segment_tx.clone(),
                ) {
                    cap.mic = Some(sess);
                }
            }
        });
        let on_release = Arc::new(move || {
            let Some(state) = weak_rel.upgrade() else {
                return;
            };
            state.dictate_active.store(false, Ordering::SeqCst);
            let mut cap = state.capture.lock();
            if let Some(mut sess) = cap.mic.take() {
                sess.stop();
            }
        });
        let handle = HoldToSpeakHandle::start(req.middle_mouse.unwrap_or(false), on_press, on_release);
        let label = handle.trigger_label.clone();
        *st.dictate_hold.lock() = Some(handle);
        return Json(json!({ "ok": true, "hotkey_armed": true, "mode": "hold", "shortcut": label }))
            .into_response();
    }

    let state_weak = Arc::downgrade(&st);
    let cb = Arc::new(move || {
        let Some(state) = state_weak.upgrade() else {
            return;
        };
        let was_active = state.dictate_active.fetch_xor(true, Ordering::SeqCst);
        let now_active = !was_active;
        state.pipeline_cfg.lock().dictate_paste_on_you = now_active;
        let mut cap = state.capture.lock();
        if now_active {
            if cap.mic.is_none() {
                if let Ok(sess) = CaptureSession::start(
                    None,
                    SpeakerChannel::You,
                    0.015,
                    MaxSpeechMode::Auto,
                    state.telemetry_tx.clone(),
                    state.segment_tx.clone(),
                ) {
                    cap.mic = Some(sess);
                }
            }
        } else if let Some(mut sess) = cap.mic.take() {
            sess.stop();
        }
    });

    match GlobalHotkeyHandle::register_ctrl_alt_space(cb) {
        Ok(handle) => {
            let label = handle.shortcut_label.clone();
            *st.dictate_hotkey.lock() = Some(handle);
            Json(json!({ "ok": true, "hotkey_armed": true, "mode": "tap", "shortcut": label }))
                .into_response()
        }
        Err(e) => (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "hotkey_armed": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
struct WorkerProxyReq {
    worker_url: Option<String>,
    token: Option<String>,
    kind: String,
    model_id: String,
    params: Value,
}

async fn api_worker_proxy(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<WorkerProxyReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let cfg = st.worker_cfg.lock().clone();
    let base = req
        .worker_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cfg.endpoint_url.clone());
    let token = req
        .token
        .filter(|s| !s.trim().is_empty())
        .or_else(|| (!cfg.auth_token.is_empty()).then_some(cfg.auth_token));
    let url = format!("{}/jobs", base.trim_end_matches('/'));
    let mut builder = st
        .http
        .post(&url)
        .timeout(Duration::from_secs(180))
        .json(&json!({
            "kind": req.kind,
            "modelId": req.model_id,
            "params": req.params,
        }));
    if let Some(tok) = token {
        builder = builder.bearer_auth(tok);
    }
    match builder.send().await {
        Ok(r) => {
            let status = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::OK);
            let body: Value = r.json().await.unwrap_or_else(|_| json!({ "error": "invalid json" }));
            (status, Json(body)).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "error": format!("GPU worker unreachable at {base}: {e}") })),
        )
            .into_response(),
    }
}

// ── Phase 5 Endpoints: Continuous OCR Loop, 3-Pass Dub Translation, AI Meeting Chapters, Live TTS ──

async fn api_ocr_loop_start(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(cfg): Json<OcrLoopConfig>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(start_ocr_loop(st, cfg)).into_response()
}

async fn api_ocr_loop_stop(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let stopped = stop_ocr_loop(&st);
    Json(json!({ "ok": true, "stopped": stopped })).into_response()
}

async fn api_ocr_loop_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(ocr_loop_status(&st)).into_response()
}

async fn api_dub_translate_cues(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<DubTranslateCuesReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(translate_dub_cues(&st, req).await).into_response()
}

#[derive(Deserialize)]
struct MeetingSummarizeReq {
    session_id: i64,
}

async fn api_meetings_summarize(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<MeetingSummarizeReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(summarize_meeting_session(&st, req.session_id).await).into_response()
}

async fn api_tts_speak(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<SpeakReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(synthesize_speech_audio(&st, req).await).into_response()
}

// ── Phase 6 Endpoints: Audio Ducking, Autostart, Local llama-server, Colab WS, RunPod/Modal Provision, Media Stream ──

#[derive(Deserialize)]
struct DuckReq {
    duck: bool,
}

async fn api_audio_duck(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<DuckReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let duck = req.duck;
    let res = tokio::task::spawn_blocking(move || set_system_audio_ducking(duck))
        .await
        .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())));
    match res {
        Ok(()) => Json(json!({ "ok": true, "ducking": duck })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_autostart_get(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let enabled = tokio::task::spawn_blocking(get_autostart_enabled)
        .await
        .unwrap_or(false);
    Json(json!({ "ok": true, "enabled": enabled })).into_response()
}

#[derive(Deserialize)]
struct AutostartSetReq {
    enabled: bool,
}

async fn api_autostart_set(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AutostartSetReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("SeaVoice.exe"));
    let enable = req.enabled;
    let res = tokio::task::spawn_blocking(move || set_autostart_enabled(enable, &exe))
        .await
        .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())));
    match res {
        Ok(v) => Json(json!({ "ok": true, "enabled": v })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_llm_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let mut mgr = st.llm_mgr.lock();
    let running = mgr.is_running();
    Json(json!({
        "ok": true,
        "running": running,
        "port": mgr.port(),
        "model_id": mgr.model_id,
        "llama_server_found": discover_llama_server(&st.data_dir).is_some(),
    }))
    .into_response()
}

#[derive(Deserialize)]
struct LlmStartReq {
    model_id: String,
    gguf_path: Option<String>,
}

async fn api_llm_start(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<LlmStartReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let path = match req.gguf_path.filter(|s| !s.trim().is_empty()) {
        Some(p) => PathBuf::from(p),
        None => {
            let manifest = st.models.load_manifest().unwrap_or_default();
            match manifest.models.get(&req.model_id) {
                Some(rec) => PathBuf::from(&rec.file_path),
                None => {
                    return (
                        StatusCode::NOT_FOUND,
                        Json(json!({ "ok": false, "error": format!("Model '{}' is not downloaded yet", req.model_id) })),
                    )
                        .into_response()
                }
            }
        }
    };
    let res = st.llm_mgr.lock().start(&st.data_dir, &req.model_id, &path);
    match res {
        Ok(port) => Json(json!({
            "ok": true,
            "model_id": req.model_id,
            "port": port,
            "base_url": format!("http://127.0.0.1:{port}/v1"),
        }))
        .into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

async fn api_llm_stop(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let stopped = st.llm_mgr.lock().stop();
    Json(json!({ "ok": true, "stopped": stopped })).into_response()
}

#[derive(Deserialize)]
struct WorkerProvisionReq {
    backend: String, // "runpod" | "modal"
    gpu_type: Option<String>,
    endpoint_url: Option<String>,
}

async fn api_worker_provision(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<WorkerProvisionReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let key = st
        .vault
        .get_provider(&req.backend)
        .ok()
        .flatten()
        .map(|c| c.api_key)
        .unwrap_or_default();
    let gpu = req.gpu_type.as_deref().unwrap_or("NVIDIA L4");
    match provision_serverless_gpu(&st.http, &req.backend, &key, gpu, req.endpoint_url.as_deref()).await {
        Ok(v) => Json(v).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

/// Real In-App Colab WebSocket Handshake Server (`colab-mcp` pattern):
/// Remote Colab worker connects here, sends `{ "type":"worker_ready", "endpoint_url":"...", "token":"..." }`
/// and SeaVoice binds it live with zero manual copy-paste!
async fn api_cloud_ws(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    ws: WebSocketUpgrade,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    ws.on_upgrade(move |socket| handle_cloud_ws(st, socket))
        .into_response()
}

async fn handle_cloud_ws(st: Arc<DaemonState>, mut socket: WebSocket) {
    let _ = socket
        .send(Message::Text(
            json!({ "type": "seavoice_hello", "version": env!("CARGO_PKG_VERSION") })
                .to_string()
                .into(),
        ))
        .await;
    while let Some(Ok(msg)) = socket.recv().await {
        if let Message::Text(txt) = msg {
            if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                if val["type"].as_str() == Some("worker_ready") {
                    if let Some(ep) = val["endpoint_url"].as_str().filter(|s| !s.trim().is_empty()) {
                        let tok = val["token"].as_str().unwrap_or("").to_string();
                        {
                            let mut cfg = st.worker_cfg.lock();
                            cfg.backend = "colab-bridge".into();
                            cfg.endpoint_url = ep.trim_end_matches('/').to_string();
                            if !tok.is_empty() {
                                cfg.auth_token = tok;
                            }
                        }
                        st.pipeline_cfg.lock().worker_url = ep.trim_end_matches('/').to_string();
                        save_persisted_settings(&st);
                        let _ = socket
                            .send(Message::Text(
                                json!({ "type": "bound", "ok": true, "endpoint_url": ep })
                                    .to_string()
                                    .into(),
                            ))
                            .await;
                    }
                } else if val["type"].as_str() == Some("ping") {
                    let _ = socket
                        .send(Message::Text(json!({ "type": "pong" }).to_string().into()))
                        .await;
                }
            }
        }
    }
}

#[derive(Deserialize)]
struct MediaFileQuery {
    path: String,
}

/// True HTTP 206 Partial Content (`Range: bytes=start-end`) media streaming for fast seeking on multi-GB MP4/WAV files.
async fn api_media_file(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<MediaFileQuery>,
) -> impl IntoResponse {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let p = PathBuf::from(&q.path);
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        _ => return StatusCode::FORBIDDEN.into_response(),
    };
    let Ok(mut file) = tokio::fs::File::open(&p).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(meta) = file.metadata().await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let total = meta.len();
    if total == 0 {
        return ([(header::CONTENT_TYPE, mime)], Vec::<u8>::new()).into_response();
    }

    const MAX_CHUNK: u64 = 4 * 1024 * 1024; // 4 MB cap per Range request keeps RAM tiny even on 4GB videos
    if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some(spec) = range_hdr.strip_prefix("bytes=") {
            let mut parts = spec.split('-');
            let start = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
                .min(total - 1);
            let req_end = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or_else(|| (start + MAX_CHUNK - 1).min(total - 1));
            let end = req_end.min(total - 1).min(start + MAX_CHUNK - 1);
            let len = (end - start + 1) as usize;
            if file.seek(std::io::SeekFrom::Start(start)).await.is_ok() {
                let mut buf = vec![0u8; len];
                if file.read_exact(&mut buf).await.is_ok() {
                    return (
                        StatusCode::PARTIAL_CONTENT,
                        [
                            (header::CONTENT_TYPE, mime.to_string()),
                            (header::ACCEPT_RANGES, "bytes".to_string()),
                            (header::CONTENT_LENGTH, len.to_string()),
                            (header::CONTENT_RANGE, format!("bytes {start}-{end}/{total}")),
                        ],
                        buf,
                    )
                        .into_response();
                }
            }
        }
    }

    // Initial non-range request: cap read to 4 MB or full file if smaller, advertising Accept-Ranges: bytes
    let read_len = total.min(MAX_CHUNK) as usize;
    let mut buf = vec![0u8; read_len];
    if file.read_exact(&mut buf).await.is_ok() {
        let status = if (read_len as u64) < total {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        };
        return (
            status,
            [
                (header::CONTENT_TYPE, mime.to_string()),
                (header::ACCEPT_RANGES, "bytes".to_string()),
                (header::CONTENT_LENGTH, read_len.to_string()),
                (
                    header::CONTENT_RANGE,
                    format!("bytes 0-{}/{total}", read_len.saturating_sub(1)),
                ),
            ],
            buf,
        )
            .into_response();
    }
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

async fn api_system_pick_file(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let res = tokio::task::spawn_blocking(pick_media_file_interactive)
        .await
        .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())));
    match res {
        Ok(Some(path)) => Json(json!({ "ok": true, "picked": true, "path": path })).into_response(),
        Ok(None) => Json(json!({ "ok": true, "picked": false })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

async fn api_pipeline_diagnostics(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let cfg = st.pipeline_cfg.lock().clone();
    let connected = st.vault.list_connected_ids().unwrap_or_default();
    let eng_status = st.transcribe.status();
    let local_worker = eng_status.loaded || cfg.asr_tier == "local";
    let llm_running = st.llm_mgr.lock().is_running();
    let last_err = st.last_pipeline_error.lock().clone();

    let asr_ready = if cfg.asr_tier == "local" {
        eng_status.loaded
    } else if cfg.asr_tier == "cloud-gpu" {
        true
    } else {
        connected.iter().any(|id| id == &cfg.asr_provider_id)
    };
    let mt_ready = if cfg.translation_provider_id == "local-gguf" {
        llm_running
    } else if matches!(
        cfg.translation_provider_id.as_str(),
        "lmstudio" | "ollama" | "openai-compatible"
    ) {
        true
    } else {
        connected.iter().any(|id| id == &cfg.translation_provider_id)
    };

    let hint = if !asr_ready && !mt_ready {
        format!(
            "Connect '{}' + '{}' in Cloud APIs Vault, OR click Start Local RTX 4070 CUDA Worker for offline ASR.",
            cfg.asr_provider_id, cfg.translation_provider_id
        )
    } else if !asr_ready {
        format!(
            "ASR '{}' needs a saved API key in Cloud APIs Vault (or switch Live ASR Backend to Local GPU Worker).",
            cfg.asr_provider_id
        )
    } else if !mt_ready {
        format!(
            "Translator '{}' needs a saved API key in Cloud APIs Vault (or launch local llama-server).",
            cfg.translation_provider_id
        )
    } else {
        String::new()
    };

    Json(json!({
        "ok": true,
        "asr_ready": asr_ready,
        "translation_ready": mt_ready,
        "local_worker_running": local_worker,
        "llm_running": llm_running,
        "connected_providers": connected,
        "last_error": last_err,
        "hint": hint,
    }))
    .into_response()
}

async fn api_overlay_prefs_get(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(st.overlay_prefs.lock().clone()).into_response()
}

async fn api_overlay_prefs_set(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(prefs): Json<OverlayPrefs>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    *st.overlay_prefs.lock() = prefs.clone();
    save_persisted_settings(&st);
    Json(json!({ "ok": true, "prefs": prefs })).into_response()
}

// ── Local OpenAI-Compatible Provider Auto-Discovery (LM Studio / Ollama / llama-server / Custom) ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredLocalModel {
    pub id: String,
    pub display_name: Option<String>,
    pub owned_by: Option<String>,
    pub loaded: Option<bool>,
    pub downloaded: Option<bool>,
    pub quantization: Option<String>,
    pub params: Option<String>,
    pub size_bytes: Option<u64>,
    pub max_context_length: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiscoveredLocalProvider {
    id: String,
    name: String,
    base_url: String,
    online: bool,
    cli_available: bool,
    latency_ms: Option<u64>,
    models: Vec<DiscoveredLocalModel>,
    active: bool,
    active_model: Option<String>,
    hint: String,
}

fn discover_lms_cli() -> Option<PathBuf> {
    if let Ok(env_p) = std::env::var("SEAVOICE_LMS_CLI") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let p = PathBuf::from(home).join(".lmstudio").join("bin").join("lms.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("LM-Studio")
            .join("app")
            .join("resources")
            .join("app")
            .join(".webpack")
            .join("lms.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    for name in ["lms.exe", "lms"] {
        let mut cmd = std::process::Command::new(name);
        cmd.arg("--version");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                return Some(PathBuf::from(name));
            }
        }
    }
    None
}

fn run_lms_hidden(lms: &PathBuf, args: &[&str]) -> Result<String, String> {
    let mut cmd = std::process::Command::new(lms);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| format!("lms exec failed: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(format!("lms {:?} failed: {}", args, stderr.trim()))
    }
}

fn parse_lms_ls_json(raw: &str) -> Vec<DiscoveredLocalModel> {
    // `lms ls --json` may print a status line like "Starting local model service..." before `[`
    let Some(start) = raw.find('[') else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw[start..]) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let mtype = item["type"].as_str().unwrap_or("llm").to_ascii_lowercase();
        if mtype != "llm" && mtype != "vlm" {
            continue;
        }
        let Some(key) = item["modelKey"].as_str() else {
            continue;
        };
        let quant = item["quantization"]["name"]
            .as_str()
            .or_else(|| item["quantization"].as_str())
            .map(String::from);
        out.push(DiscoveredLocalModel {
            id: key.to_string(),
            display_name: item["displayName"].as_str().map(String::from),
            owned_by: item["publisher"].as_str().map(String::from),
            loaded: Some(false),
            downloaded: Some(true),
            quantization: quant,
            params: item["paramsString"].as_str().map(String::from),
            size_bytes: item["sizeBytes"].as_u64(),
            max_context_length: item["maxContextLength"].as_u64(),
        });
    }
    out
}

pub(crate) async fn ensure_lmstudio_ready_and_loaded(
    st: &DaemonState,
    base_url: &str,
    model_id: &str,
) -> Result<bool, String> {
    let base = base_url.trim().trim_end_matches('/');
    let origin = origin_from_base_url(base);

    // 1. Check if LM Studio server is already listening
    let mut online = st
        .local_http
        .get(format!("{base}/models"))
        .timeout(Duration::from_millis(600))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);

    // 2. If offline, auto-start LM Studio headless server via `lms server start`
    if !online {
        let Some(lms) = discover_lms_cli() else {
            return Err("LM Studio CLI (`lms.exe`) not found and server is offline on port 1234".into());
        };
        let lms_clone = lms.clone();
        let _ = tokio::task::spawn_blocking(move || run_lms_hidden(&lms_clone, &["server", "start"]))
            .await;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if st
                .local_http
                .get(format!("{base}/models"))
                .timeout(Duration::from_millis(500))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false)
            {
                online = true;
                break;
            }
        }
    }

    if !online {
        return Err("LM Studio server did not respond on 127.0.0.1:1234 after `lms server start`".into());
    }

    // 3. Check if requested model is already loaded in VRAM via `/api/v0/models`
    let mut is_loaded = false;
    if let Ok(resp) = st
        .local_http
        .get(format!("{origin}/api/v0/models"))
        .timeout(Duration::from_millis(700))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val["data"].as_array() {
                    is_loaded = arr.iter().any(|item| {
                        item["id"].as_str() == Some(model_id)
                            && item["state"].as_str() == Some("loaded")
                    });
                }
            }
        }
    }

    // 4. If not loaded yet, unload any other model first (prevents 8GB VRAM OOM/leaks),
    // then load headlessly with 15-minute idle TTL (`--ttl 900`)
    if !is_loaded && !model_id.trim().is_empty() {
        let Some(lms) = discover_lms_cli() else {
            let msg = format!(
                "Model '{model_id}' is not loaded in LM Studio and `lms.exe` CLI was not found"
            );
            st.log_event(
                "error",
                "lmstudio",
                msg.clone(),
                None,
                Some("Open LM Studio and load the model manually, or install LM Studio CLI (`lms`).".into()),
            );
            return Err(msg);
        };
        let mid = model_id.to_string();
        st.log_event(
            "info",
            "lmstudio",
            format!("Loading '{mid}' into LM Studio GPU memory..."),
            None,
            None,
        );
        let load_res = tokio::task::spawn_blocking(move || {
            // Free previously loaded models so VRAM never stacks/leaks
            let _ = run_lms_hidden(&lms, &["unload", "--all"]);
            run_lms_hidden(&lms, &["load", &mid, "--yes", "--ttl", "900"])
        })
        .await
        .map_err(|e| e.to_string())?;
        if let Err(err) = load_res {
            st.log_event(
                "error",
                "lmstudio",
                format!("Failed to load LM Studio model '{model_id}'"),
                Some(err.clone()),
                Some("Check free GPU VRAM (unload ASR or pick a smaller quant like Q3/Q4) and verify model exists in LM Studio.".into()),
            );
            return Err(err);
        }
        is_loaded = true;
        st.log_event(
            "info",
            "lmstudio",
            format!("LM Studio loaded '{model_id}' (idle auto-unload TTL: 15m)"),
            None,
            None,
        );
    }

    Ok(is_loaded)
}

fn origin_from_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    trimmed
        .strip_suffix("/v1")
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_string()
}

async fn get_cached_lms_disk_models(st: &DaemonState, force: bool) -> Vec<DiscoveredLocalModel> {
    if !force {
        if let Some((at, cached)) = st.lms_disk_cache.lock().clone() {
            if at.elapsed() < Duration::from_secs(60) {
                return cached;
            }
        }
    }
    let Some(lms) = discover_lms_cli() else {
        return Vec::new();
    };
    let parsed = match tokio::task::spawn_blocking(move || run_lms_hidden(&lms, &["ls", "--json"])).await {
        Ok(Ok(raw)) => parse_lms_ls_json(&raw),
        Ok(Err(e)) => {
            st.log_event("warn", "lmstudio", "lms ls --json returned an error", Some(e), None);
            Vec::new()
        }
        Err(_) => Vec::new(),
    };
    *st.lms_disk_cache.lock() = Some((Instant::now(), parsed.clone()));
    parsed
}

async fn probe_local_provider(
    client: &reqwest::Client,
    id: &str,
    name: &str,
    base_url: &str,
    api_key: Option<&str>,
    hint: &str,
    active_provider_id: &str,
    active_model: &str,
    disk_models: Option<&[DiscoveredLocalModel]>,
) -> DiscoveredLocalProvider {
    let base = base_url.trim().trim_end_matches('/').to_string();
    let t0 = Instant::now();
    let models_url = format!("{base}/models");
    let mut req = client.get(&models_url).timeout(Duration::from_millis(650));
    if let Some(k) = api_key.filter(|k| !k.is_empty()) {
        req = req.bearer_auth(k);
    }

    let mut online = false;
    let mut latency_ms = None;
    let mut models: Vec<DiscoveredLocalModel> = Vec::new();
    let cli_available = id == "lmstudio" && discover_lms_cli().is_some();

    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            online = true;
            latency_ms = Some(t0.elapsed().as_millis() as u64);
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val["data"].as_array() {
                    for item in arr {
                        if let Some(mid) = item["id"].as_str() {
                            let low = mid.to_ascii_lowercase();
                            // Filter out embedding-only models from translation dropdowns when possible
                            if low.contains("embed") || low.contains("bge-") {
                                continue;
                            }
                            models.push(DiscoveredLocalModel {
                                id: mid.to_string(),
                                display_name: None,
                                owned_by: item["owned_by"].as_str().map(String::from),
                                loaded: None,
                                downloaded: Some(true),
                                quantization: None,
                                params: None,
                                size_bytes: None,
                                max_context_length: None,
                            });
                        }
                    }
                }
            }
        }
    }

    // LM Studio native `/api/v0/models` metadata enrichment (loaded state, quant, context length)
    if id == "lmstudio" {
        let origin = origin_from_base_url(&base);
        if let Ok(resp) = client
            .get(format!("{origin}/api/v0/models"))
            .timeout(Duration::from_millis(550))
            .send()
            .await
        {
            if resp.status().is_success() {
                if !online {
                    online = true;
                    latency_ms = Some(t0.elapsed().as_millis() as u64);
                }
                if let Ok(val) = resp.json::<Value>().await {
                    if let Some(arr) = val["data"].as_array() {
                        let mut meta_map: HashMap<String, (bool, Option<String>, Option<u64>, String)> =
                            HashMap::new();
                        for item in arr {
                            let Some(mid) = item["id"].as_str() else {
                                continue;
                            };
                            let mtype = item["type"].as_str().unwrap_or("llm").to_ascii_lowercase();
                            if mtype == "embeddings" {
                                continue;
                            }
                            let loaded = item["state"].as_str() == Some("loaded");
                            let quant = item["quantization"].as_str().map(String::from);
                            let ctx = item["max_context_length"].as_u64();
                            meta_map.insert(mid.to_string(), (loaded, quant, ctx, mtype));
                        }
                        if models.is_empty() && !meta_map.is_empty() {
                            for (mid, (loaded, quant, ctx, _)) in &meta_map {
                                models.push(DiscoveredLocalModel {
                                    id: mid.clone(),
                                    display_name: None,
                                    owned_by: Some("lmstudio".into()),
                                    loaded: Some(*loaded),
                                    downloaded: Some(true),
                                    quantization: quant.clone(),
                                    params: None,
                                    size_bytes: None,
                                    max_context_length: *ctx,
                                });
                            }
                        } else {
                            for m in &mut models {
                                if let Some((loaded, quant, ctx, _)) = meta_map.get(&m.id) {
                                    m.loaded = Some(*loaded);
                                    m.quantization = quant.clone();
                                    m.max_context_length = *ctx;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Merge cached downloaded LM Studio models from disk (fast — no subprocess on regular polls!)
        if let Some(disk_list) = disk_models {
            for dm in disk_list {
                if let Some(existing) = models.iter_mut().find(|m| m.id == dm.id) {
                    if existing.display_name.is_none() {
                        existing.display_name = dm.display_name.clone();
                    }
                    if existing.quantization.is_none() {
                        existing.quantization = dm.quantization.clone();
                    }
                    if existing.params.is_none() {
                        existing.params = dm.params.clone();
                    }
                    if existing.size_bytes.is_none() {
                        existing.size_bytes = dm.size_bytes;
                    }
                    if existing.max_context_length.is_none() {
                        existing.max_context_length = dm.max_context_length;
                    }
                } else {
                    models.push(dm.clone());
                }
            }
        }
    }

    // Ollama native `/api/tags` fallback if /v1/models returned empty
    if id == "ollama" && models.is_empty() {
        let origin = origin_from_base_url(&base);
        if let Ok(resp) = client
            .get(format!("{origin}/api/tags"))
            .timeout(Duration::from_millis(550))
            .send()
            .await
        {
            if resp.status().is_success() {
                if !online {
                    online = true;
                    latency_ms = Some(t0.elapsed().as_millis() as u64);
                }
                if let Ok(val) = resp.json::<Value>().await {
                    if let Some(arr) = val["models"].as_array() {
                        for item in arr {
                            if let Some(mname) = item["name"].as_str() {
                                models.push(DiscoveredLocalModel {
                                    id: mname.to_string(),
                                    display_name: None,
                                    owned_by: Some("ollama".into()),
                                    loaded: Some(true),
                                    downloaded: Some(true),
                                    quantization: item["details"]["quantization_level"]
                                        .as_str()
                                        .map(String::from),
                                    params: item["details"]["parameter_size"]
                                        .as_str()
                                        .map(String::from),
                                    size_bytes: item["size"].as_u64(),
                                    max_context_length: None,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // Put loaded models first, then alphabetical
    models.sort_by(|a, b| {
        let la = a.loaded.unwrap_or(false);
        let lb = b.loaded.unwrap_or(false);
        lb.cmp(&la).then_with(|| a.id.cmp(&b.id))
    });

    let is_active = active_provider_id == id;
    DiscoveredLocalProvider {
        id: id.to_string(),
        name: name.to_string(),
        base_url: base,
        online,
        cli_available,
        latency_ms,
        models,
        active: is_active,
        active_model: if is_active {
            Some(active_model.to_string())
        } else {
            None
        },
        hint: hint.to_string(),
    }
}

#[derive(Deserialize, Default)]
struct LocalProvidersQuery {
    lmstudio_url: Option<String>,
    ollama_url: Option<String>,
    custom_url: Option<String>,
    force: Option<bool>,
}

async fn api_local_providers(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<LocalProvidersQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let pipe = st.pipeline_cfg.lock().clone();
    let lm_cred = st.vault.get_provider("lmstudio").ok().flatten();
    let ol_cred = st.vault.get_provider("ollama").ok().flatten();
    let custom_cred = st.vault.get_provider("openai-compatible").ok().flatten();

    let lm_url = q
        .lmstudio_url
        .filter(|s| !s.trim().is_empty())
        .or_else(|| lm_cred.as_ref().and_then(|c| c.base_url.clone()))
        .unwrap_or_else(|| "http://127.0.0.1:1234/v1".into());
    let ol_url = q
        .ollama_url
        .filter(|s| !s.trim().is_empty())
        .or_else(|| ol_cred.as_ref().and_then(|c| c.base_url.clone()))
        .unwrap_or_else(|| "http://127.0.0.1:11434/v1".into());
    let llama_url = st
        .llm_mgr
        .lock()
        .base_url()
        .unwrap_or_else(|| "http://127.0.0.1:8080/v1".into());
    let custom_url_opt = q
        .custom_url
        .filter(|s| !s.trim().is_empty())
        .or_else(|| custom_cred.as_ref().and_then(|c| c.base_url.clone()));

    let disk_models = get_cached_lms_disk_models(&st, q.force.unwrap_or(false)).await;

    let (p_lm, p_ol, p_llama) = tokio::join!(
        probe_local_provider(
            &st.local_http,
            "lmstudio",
            "LM Studio",
            &lm_url,
            lm_cred.as_ref().map(|c| c.api_key.as_str()),
            "LM Studio → Developer → Start Server (default port 1234)",
            &pipe.translation_provider_id,
            &pipe.translation_model,
            Some(&disk_models),
        ),
        probe_local_provider(
            &st.local_http,
            "ollama",
            "Ollama",
            &ol_url,
            ol_cred.as_ref().map(|c| c.api_key.as_str()),
            "Run `ollama serve` locally on port 11434",
            &pipe.translation_provider_id,
            &pipe.translation_model,
            None,
        ),
        probe_local_provider(
            &st.local_http,
            "local-gguf",
            "llama-server (Built-in)",
            &llama_url,
            None,
            "Launch supervised GGUF llama-server from Local Models",
            &pipe.translation_provider_id,
            &pipe.translation_model,
            None,
        ),
    );

    let mut providers = vec![p_lm, p_ol, p_llama];
    if let Some(curl) = custom_url_opt {
        if curl != lm_url && curl != ol_url && curl != llama_url {
            let p_custom = probe_local_provider(
                &st.local_http,
                "openai-compatible",
                "Custom Local Server",
                &curl,
                custom_cred.as_ref().map(|c| c.api_key.as_str()),
                "Any OpenAI-compatible local endpoint (/v1/models)",
                &pipe.translation_provider_id,
                &pipe.translation_model,
                None,
            )
            .await;
            providers.push(p_custom);
        }
    }

    Json(json!({
        "ok": true,
        "bootstrap_in_progress": st.bootstrap_in_progress.load(Ordering::Relaxed),
        "active_tier": pipe.translation_tier,
        "active_provider_id": pipe.translation_provider_id,
        "active_model": pipe.translation_model,
        "providers": providers,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct LocalProviderUnloadReq {
    provider_id: String,
    model: Option<String>,
}

async fn api_local_provider_unload(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<LocalProviderUnloadReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if req.provider_id == "lmstudio" {
        let Some(lms) = discover_lms_cli() else {
            let err = "LM Studio CLI (`lms.exe`) not found — unload the model inside LM Studio.".to_string();
            st.log_event("error", "lmstudio", err.clone(), None, None);
            return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err }))).into_response();
        };
        let target = req.model.clone().filter(|s| !s.trim().is_empty());
        let res = tokio::task::spawn_blocking(move || {
            if let Some(m) = target {
                run_lms_hidden(&lms, &["unload", &m])
            } else {
                run_lms_hidden(&lms, &["unload", "--all"])
            }
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        return match res {
            Ok(_) => {
                st.log_event(
                    "info",
                    "lmstudio",
                    format!(
                        "Unloaded LM Studio model ({}) and freed VRAM",
                        req.model.as_deref().unwrap_or("all")
                    ),
                    None,
                    None,
                );
                Json(json!({ "ok": true, "unloaded": req.model.unwrap_or_else(|| "all".into()) }))
                    .into_response()
            }
            Err(e) => {
                st.log_event("error", "lmstudio", "LM Studio unload failed", Some(e.clone()), None);
                (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": e }))).into_response()
            }
        };
    }
    if req.provider_id == "local-gguf" {
        let stopped = st.llm_mgr.lock().stop();
        st.log_event("info", "llama-server", "Stopped local llama-server to free VRAM", None, None);
        return Json(json!({ "ok": true, "stopped": stopped })).into_response();
    }
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct AsrLoadReq {
    model_id: String,
}

async fn api_asr_load(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AsrLoadReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let model_id = req.model_id.trim().to_string();
    if model_id.is_empty() {
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "model_id required" })))
            .into_response();
    }
    // Integrity Gate — reject incomplete/partial downloads before touching ggml
    let verified_list = live_pro::verify_asr_models(&st.data_dir);
    if let Some(entry) = verified_list.iter().find(|m| m.id == model_id) {
        if entry.status == "incomplete" {
            let err = format!(
                "Model '{}' has an incomplete download ({}). Resume or clean it first.",
                entry.name,
                entry.issues.join("; ")
            );
            st.log_event(
                "error",
                "integrity",
                err.clone(),
                Some(entry.incomplete_files.join(", ")),
                Some("Open Speech Model Picker and click Resume or Clean.".into()),
            );
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "integrity_status": "incomplete",
                    "issues": entry.issues,
                    "incomplete_files": entry.incomplete_files,
                    "error": err
                })),
            )
                .into_response();
        }
    }

    st.log_event(
        "info",
        "asr",
        format!("Loading '{model_id}' in pure-Rust transcribe.cpp engine..."),
        None,
        None,
    );
    let eng = st.transcribe.clone();
    let ddir = st.data_dir.clone();
    let mid = model_id.clone();
    let res = tokio::task::spawn_blocking(move || eng.load_model(&ddir, &mid))
        .await
        .unwrap_or_else(|e| Err(format!("Load thread failed: {e}")));

    match res {
        Ok(status) => {
            {
                let mut pipe = st.pipeline_cfg.lock();
                pipe.asr_tier = "local".into();
                pipe.asr_provider_id = "transcribe-cpp".into();
                pipe.asr_model = model_id.clone();
            }
            *st.last_pipeline_error.lock() = None;
            save_persisted_settings(&st);
            st.log_event(
                "info",
                "asr",
                format!(
                    "Loaded '{}' on {} ({}ms)",
                    status.model_name.as_deref().unwrap_or(&model_id),
                    status.device_name,
                    status.load_ms.unwrap_or(0)
                ),
                Some(format!("Backend: {} · VAD: {}", status.backend, status.vad_loaded)),
                None,
            );
            Json(json!({
                "ok": true,
                "outputs": {
                    "model_id": status.model_id,
                    "backend": status.backend,
                    "device": status.device_name,
                    "elapsed_ms": status.load_ms.unwrap_or(0),
                    "vad_loaded": status.vad_loaded,
                },
                "config": st.pipeline_cfg.lock().clone()
            }))
            .into_response()
        }
        Err(err) => {
            st.log_event(
                "error",
                "asr",
                format!("Failed to load '{model_id}'"),
                Some(err.clone()),
                Some("Ensure the GGUF model is verified on disk or imported via Add model file...".into()),
            );
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err }))).into_response()
        }
    }
}

#[derive(Deserialize, Default)]
struct AsrUnloadReq {
    #[allow(dead_code)]
    model_id: Option<String>,
}

async fn api_asr_unload(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    _body: Option<Json<AsrUnloadReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let unloaded = st.transcribe.unload();
    st.log_event(
        "info",
        "asr",
        match &unloaded {
            Some(id) => format!("Unloaded speech model '{id}' and freed native memory"),
            None => "Speech engine already idle".into(),
        },
        None,
        None,
    );
    Json(json!({ "ok": true, "outputs": { "unloaded": unloaded } })).into_response()
}

async fn api_diagnostics_logs(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let events: Vec<DiagnosticEvent> = st.diagnostics_log.lock().iter().rev().cloned().collect();
    let error_count = events.iter().filter(|e| e.level == "error").count();
    Json(json!({
        "ok": true,
        "error_count": error_count,
        "events": events,
    }))
    .into_response()
}

async fn api_diagnostics_clear(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    st.diagnostics_log.lock().clear();
    *st.last_pipeline_error.lock() = None;
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
struct LocalProviderConnectReq {
    provider_id: String,
    base_url: Option<String>,
    model: String,
    api_key: Option<String>,
    auto_load: Option<bool>,
}

async fn api_local_provider_connect(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<LocalProviderConnectReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let pid = req.provider_id.trim().to_string();
    let model = req.model.trim().to_string();
    if pid.is_empty() || model.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "provider_id and model are required" })),
        )
            .into_response();
    }
    let base_url = req
        .base_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_base_url(&pid).to_string());
    let key = req
        .api_key
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| match pid.as_str() {
            "lmstudio" => "lm-studio".into(),
            "ollama" => "ollama".into(),
            _ => "local".into(),
        });

    let mut lm_warning: Option<String> = None;
    let mut loaded_now = false;
    if pid == "lmstudio" && req.auto_load.unwrap_or(true) {
        match ensure_lmstudio_ready_and_loaded(&st, &base_url, &model).await {
            Ok(loaded) => loaded_now = loaded,
            Err(e) => lm_warning = Some(e),
        }
    }

    let _ = st.vault.set_provider(&ProviderCredential {
        provider_id: pid.clone(),
        api_key: key,
        base_url: Some(base_url.clone()),
        default_model: Some(model.clone()),
    });

    let updated_cfg = {
        let mut cfg = st.pipeline_cfg.lock();
        cfg.translation_tier = "local".into();
        cfg.translation_provider_id = pid.clone();
        cfg.translation_model = model.clone();
        cfg.clone()
    };
    *st.last_pipeline_error.lock() = None;
    save_persisted_settings(&st);

    Json(json!({
        "ok": true,
        "provider_id": pid,
        "base_url": base_url,
        "model": model,
        "loaded": loaded_now,
        "warning": lm_warning,
        "config": updated_cfg,
    }))
    .into_response()
}

/// Smart Local Mode Bootstrap (`POST /api/local/bootstrap`):
/// 1. Starts Local CUDA GPU Worker for Speech-to-Text (ASR) if not running + binds `asr_tier = "local"`
/// 2. Auto-starts LM Studio headless server (`lms server start`) + auto-loads selected/first downloaded LLM model (`lms load`)
#[derive(Deserialize, Default)]
struct LocalBootstrapReq {
    asr_model: Option<String>,
    llm_model: Option<String>,
    start_gpu_worker: Option<bool>,
    start_lmstudio: Option<bool>,
}

struct BootstrapGuard<'a>(&'a AtomicBool);
impl Drop for BootstrapGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

async fn api_local_bootstrap(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<LocalBootstrapReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    // Deduplicate concurrent bootstrap requests so we never spawn duplicate GPU workers or `lms` calls
    if st
        .bootstrap_in_progress
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Json(json!({
            "ok": true,
            "in_progress": true,
            "gpu_worker_ready": st.worker_mgr.lock().is_running(),
            "lmstudio_ready": false,
            "warnings": [],
            "config": st.pipeline_cfg.lock().clone(),
        }))
        .into_response();
    }
    let _guard = BootstrapGuard(&st.bootstrap_in_progress);
    let req = body.map(|b| b.0).unwrap_or_default();
    let want_worker = req.start_gpu_worker.unwrap_or(true);
    let want_lm = req.start_lmstudio.unwrap_or(true);
    let mut warnings: Vec<String> = Vec::new();

    // 1. Pure-Rust Native Speech Engine (transcribe.cpp + Silero VAD v6.2 — ZERO Python!)
    let mut worker_health: Option<Value> = None;
    if want_worker {
        let verified_list = live_pro::verify_asr_models(&st.data_dir);
        let chosen_asr = {
            let mut pipe = st.pipeline_cfg.lock();
            pipe.asr_tier = "local".into();
            pipe.asr_provider_id = "transcribe-cpp".into();
            if let Some(am) = req.asr_model.filter(|s| !s.trim().is_empty()) {
                pipe.asr_model = am;
            }
            // Pick best verified GGUF if configured model isn't available yet (e.g. old Python ID like sensevoice-small)
            let is_verified = verified_list
                .iter()
                .any(|m| m.id == pipe.asr_model && m.status == "verified");
            if !is_verified {
                let preferred = ["qwen3_asr06_b", "parakeet_unified_en", "parakeet_v3"];
                let fallback = preferred
                    .iter()
                    .find_map(|pid| {
                        verified_list
                            .iter()
                            .find(|m| m.id == *pid && m.status == "verified")
                    })
                    .or_else(|| verified_list.iter().find(|m| m.status == "verified"));
                if let Some(good) = fallback {
                    let old = pipe.asr_model.clone();
                    if !old.is_empty() && old != good.id {
                        st.log_event(
                            "info",
                            "asr",
                            format!("Auto-selected verified GGUF model '{}' (replacing '{old}')", good.name),
                            None,
                            None,
                        );
                    }
                    pipe.asr_model = good.id.clone();
                }
            }
            pipe.asr_model.clone()
        };

        // Ensure Silero VAD v6.2 GGUF exists (downloads 1.2 MB once if missing)
        if engine_transcribe::resolve_silero_vad_path(&st.data_dir).is_none() {
            let cancel = Arc::new(AtomicBool::new(false));
            let _ = engine_transcribe::download_silero_vad(&st.data_dir, &cancel, |_| {}).await;
        }
        let eng = st.transcribe.clone();
        let ddir = st.data_dir.clone();
        let mid = chosen_asr.clone();
        match tokio::task::spawn_blocking(move || {
            let _ = eng.ensure_vad(&ddir);
            eng.load_model(&ddir, &mid)
        })
        .await
        .unwrap_or_else(|e| Err(format!("ASR thread error: {e}")))
        {
            Ok(status) => {
                let hw = probe_local_hardware();
                worker_health = Some(json!({
                    "ok": true,
                    "engine": "transcribe.cpp (pure Rust)",
                    "gpu_name": status.device_name,
                    "vram_total_mb": hw.vram_total_mb,
                    "vram_free_mb": hw.vram_free_mb,
                    "backend": status.backend,
                    "is_gpu": status.is_gpu,
                    "vad_loaded": status.vad_loaded,
                    "asr_backends": ["transcribe-cpp", "silero-vad-v6.2"],
                    "loaded_models": status.model_id.into_iter().collect::<Vec<_>>(),
                    "load_ms": status.load_ms,
                }));
                st.log_event(
                    "info",
                    "asr",
                    format!("Native Rust engine ready: '{}' ({}ms)", chosen_asr, status.load_ms.unwrap_or(0)),
                    None,
                    None,
                );
            }
            Err(e) => {
                st.log_event("warn", "asr", format!("Could not auto-load '{chosen_asr}'"), Some(e.clone()), Some("Open Speech Model Picker to download or select a verified GGUF model.".into()));
                warnings.push(format!("Speech engine: {e}"));
            }
        }
    }

    // 2. Ensure LM Studio server is running & model is loaded headlessly via `lms`
    let mut lm_online = false;
    let mut lm_model_used = req
        .llm_model
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let cur = st.pipeline_cfg.lock().translation_model.clone();
            if cur.is_empty() || cur == "deepseek-flash" {
                String::new()
            } else {
                cur
            }
        });

    if want_lm {
        let lm_base = st
            .vault
            .get_provider("lmstudio")
            .ok()
            .flatten()
            .and_then(|c| c.base_url)
            .unwrap_or_else(|| "http://127.0.0.1:1234/v1".into());

        // If no model specified yet, pick the first downloaded LLM from `lms ls --json`
        if lm_model_used.is_empty() {
            if let Some(lms) = discover_lms_cli() {
                if let Ok(Ok(raw)) =
                    tokio::task::spawn_blocking(move || run_lms_hidden(&lms, &["ls", "--json"]))
                        .await
                {
                    if let Some(first) = parse_lms_ls_json(&raw).into_iter().next() {
                        lm_model_used = first.id;
                    }
                }
            }
        }

        match ensure_lmstudio_ready_and_loaded(&st, &lm_base, &lm_model_used).await {
            Ok(_) => {
                lm_online = true;
                let _ = st.vault.set_provider(&ProviderCredential {
                    provider_id: "lmstudio".into(),
                    api_key: "lm-studio".into(),
                    base_url: Some(lm_base),
                    default_model: (!lm_model_used.is_empty()).then(|| lm_model_used.clone()),
                });
                let mut pipe = st.pipeline_cfg.lock();
                pipe.translation_tier = "local".into();
                pipe.translation_provider_id = "lmstudio".into();
                if !lm_model_used.is_empty() {
                    pipe.translation_model = lm_model_used.clone();
                }
            }
            Err(e) => warnings.push(format!("LM Studio: {e}")),
        }
    }

    *st.last_pipeline_error.lock() = None;
    save_persisted_settings(&st);
    let final_cfg = st.pipeline_cfg.lock().clone();

    Json(json!({
        "ok": worker_health.is_some() || lm_online,
        "gpu_worker_ready": worker_health.is_some(),
        "worker_health": worker_health,
        "lmstudio_ready": lm_online,
        "lmstudio_model": lm_model_used,
        "warnings": warnings,
        "config": final_cfg,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct InstallRuntimeReq {
    runtime: String, // "htdemucs-weights" | "llama-server" | "musetalk-weights"
}

async fn api_models_install_runtime(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<InstallRuntimeReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match req.runtime.as_str() {
        "htdemucs-weights" => {
            let st_c = st.clone();
            tokio::spawn(async move {
                let res = st_c
                    .models
                    .download_verified(
                        "htdemucs",
                        &["https://dl.fbaipublicfiles.com/demucs/hybrid_transformer/955717e8-8726e21a.th".into()],
                        "separation/htdemucs/955717e8-8726e21a.th",
                        None,
                        Some(&st_c.download_tx),
                        None,
                    )
                    .await;
                if let Ok((dest, digest, sz)) = res {
                    let _ = st_c.models.record_installed(InstalledModelRecord {
                        id: "htdemucs".into(),
                        category: "separation".into(),
                        runtime: "uv-gpu-worker".into(),
                        quant: "FP16".into(),
                        file_path: dest.to_string_lossy().into_owned(),
                        sha256: digest,
                        size_bytes: sz,
                    });
                }
            });
            Json(json!({ "ok": true, "started": "htdemucs-weights" })).into_response()
        }
        "llama-server" => {
            // Query official GitHub ggml-org/llama.cpp latest release for Windows Vulkan x64 zip
            let st_c = st.clone();
            tokio::spawn(async move {
                let _ = st_c.download_tx.send(DownloadProgress {
                    model_id: "llama-server".into(),
                    stage: "downloading".into(),
                    bytes_done: 0,
                    bytes_total: 100,
                    percent: 5.0,
                    message: "Fetching latest ggml-org/llama.cpp Windows Vulkan release...".into(),
                });
                let rel_url = "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";
                let asset_url = match st_c.http.get(rel_url).send().await {
                    Ok(r) if r.status().is_success() => r
                        .json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| {
                            v["assets"].as_array().and_then(|arr| {
                                arr.iter().find_map(|a| {
                                    let name = a["name"].as_str()?;
                                    if name.contains("win-vulkan-x64") && name.ends_with(".zip") {
                                        a["browser_download_url"].as_str().map(String::from)
                                    } else {
                                        None
                                    }
                                })
                            })
                        }),
                    _ => None,
                };
                let Some(url) = asset_url else {
                    let _ = st_c.download_tx.send(DownloadProgress {
                        model_id: "llama-server".into(),
                        stage: "error".into(),
                        bytes_done: 0,
                        bytes_total: 0,
                        percent: 0.0,
                        message: "Could not resolve llama.cpp GitHub release asset".into(),
                    });
                    return;
                };
                let zip_res = st_c
                    .models
                    .download_verified(
                        "llama-server",
                        &[url],
                        "bin/llama-vulkan-win64.zip",
                        None,
                        Some(&st_c.download_tx),
                        None,
                    )
                    .await;
                if let Ok((zip_path, _, _)) = zip_res {
                    let bin_dir = st_c.data_dir.join("bin");
                    let _ = std::fs::create_dir_all(&bin_dir);
                    let _ = std::process::Command::new("tar")
                        .args([
                            "-xf",
                            &zip_path.to_string_lossy(),
                            "-C",
                            &bin_dir.to_string_lossy(),
                        ])
                        .status();
                    let _ = st_c.download_tx.send(DownloadProgress {
                        model_id: "llama-server".into(),
                        stage: "installed".into(),
                        bytes_done: 100,
                        bytes_total: 100,
                        percent: 100.0,
                        message: format!("Extracted llama-server into {}", bin_dir.display()),
                    });
                }
            });
            Json(json!({ "ok": true, "started": "llama-server" })).into_response()
        }
        "musetalk-weights" => {
            let repo = std::env::var("SEAVOICE_MUSETALK_DIR")
                .map(PathBuf::from)
                .ok()
                .filter(|p| p.is_dir())
                .or_else(|| {
                    std::env::current_dir().ok().and_then(|c| {
                        c.parent()
                            .map(|p| p.join("references").join("MuseTalk"))
                            .filter(|d| d.is_dir())
                    })
                });
            let Some(repo_dir) = repo else {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "ok": false, "error": "MuseTalk repository directory not found" })),
                )
                    .into_response();
            };
            let bat = repo_dir.join("download_weights.bat");
            if !bat.is_file() {
                return (
                    StatusCode::NOT_FOUND,
                    Json(json!({ "ok": false, "error": "download_weights.bat not found in MuseTalk repo" })),
                )
                    .into_response();
            }
            let st_c = st.clone();
            tokio::spawn(async move {
                let _ = st_c.download_tx.send(DownloadProgress {
                    model_id: "musetalk-1.5".into(),
                    stage: "downloading".into(),
                    bytes_done: 0,
                    bytes_total: 100,
                    percent: 15.0,
                    message: "Running MuseTalk 1.5 download_weights.bat...".into(),
                });
                let ok = tokio::task::spawn_blocking(move || {
                    std::process::Command::new("cmd")
                        .args(["/C", "download_weights.bat"])
                        .current_dir(&repo_dir)
                        .status()
                        .map(|s| s.success())
                        .unwrap_or(false)
                })
                .await
                .unwrap_or(false);
                let _ = st_c.download_tx.send(DownloadProgress {
                    model_id: "musetalk-1.5".into(),
                    stage: if ok { "installed" } else { "error" }.into(),
                    bytes_done: if ok { 100 } else { 0 },
                    bytes_total: 100,
                    percent: if ok { 100.0 } else { 0.0 },
                    message: if ok {
                        "MuseTalk 1.5 weights installed & ready!"
                    } else {
                        "MuseTalk download_weights.bat failed — check network/huggingface-cli"
                    }
                    .into(),
                });
            });
            Json(json!({ "ok": true, "started": "musetalk-weights" })).into_response()
        }
        other => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": format!("Unknown runtime: {other}") })),
        )
            .into_response(),
    }
}

async fn api_vad_analyze(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<Value>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let cfg = st.worker_cfg.lock().clone();
    let mut b = st
        .http
        .post(format!("{}/jobs", cfg.endpoint_url.trim_end_matches('/')))
        .timeout(Duration::from_secs(20))
        .json(&json!({
            "kind": "vad",
            "modelId": "silero-vad-v6-onnx",
            "params": req,
        }));
    if !cfg.auth_token.is_empty() {
        b = b.bearer_auth(&cfg.auth_token);
    }
    match b.send().await {
        Ok(r) => {
            let status = StatusCode::from_u16(r.status().as_u16()).unwrap_or(StatusCode::OK);
            let body: Value = r.json().await.unwrap_or_default();
            (status, Json(body)).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": format!("GPU worker unreachable for Silero VAD ONNX: {e}") })),
        )
            .into_response(),
    }
}

pub fn build_router(state: Arc<DaemonState>) -> Router {
    let cors = CorsLayer::new()
        .allow_origin(Any)
        .allow_methods([Method::GET, Method::POST, Method::DELETE, Method::OPTIONS])
        .allow_headers(Any);

    Router::new()
        .route("/", get(obs_page))
        .route("/api/health", get(api_health))
        .route("/api/hardware", get(api_hardware))
        .route("/api/devices", get(api_devices))
        .route("/api/active-app", get(api_active_app))
        .route("/api/qr", get(api_qr))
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
        .route("/api/dictate/paste", post(api_dictate_paste))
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
        .route("/api/ocr/region", post(api_ocr_region))
        .route("/api/ocr/pick-region", post(api_ocr_pick_region))
        .route("/api/ocr/loop/start", post(api_ocr_loop_start))
        .route("/api/ocr/loop/stop", post(api_ocr_loop_stop))
        .route("/api/ocr/loop/status", get(api_ocr_loop_status))
        .route("/api/dub/translate-cues", post(api_dub_translate_cues))
        .route("/api/meetings/summarize", post(api_meetings_summarize))
        .route("/api/tts/speak", post(api_tts_speak))
        .route("/api/audio/duck", post(api_audio_duck))
        .route("/api/system/autostart", get(api_autostart_get).post(api_autostart_set))
        .route("/api/system/pick-file", post(api_system_pick_file))
        .route("/api/llm/status", get(api_llm_status))
        .route("/api/llm/start", post(api_llm_start))
        .route("/api/llm/stop", post(api_llm_stop))
        .route("/api/cloud/ws", get(api_cloud_ws))
        .route("/api/worker/provision", post(api_worker_provision))
        .route("/api/media/file", get(api_media_file))
        .route("/api/vad/analyze", post(api_vad_analyze))
        .route("/api/dictate/status", get(api_dictate_status))
        .route("/api/dictate/hotkey/toggle", post(api_dictate_hotkey_toggle))
        .route("/api/worker/status", get(api_worker_status))
        .route("/api/worker/start", post(api_worker_start))
        .route("/api/worker/stop", post(api_worker_stop))
        .route("/api/worker/connect", post(api_worker_connect))
        .route("/api/worker/colab-bootstrap", get(api_worker_colab_bootstrap))
        .route("/api/worker/proxy", post(api_worker_proxy))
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
        .route("/api/live/export", get(api_live_export))
        .route("/api/live/summarize", post(api_live_summarize))
        .route("/api/audio/apps", get(api_audio_apps))
        .route("/api/sessions/{id}/entries", get(api_session_entries))
        .layer(cors)
        .with_state(state)
}

async fn api_audio_apps(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let apps = tokio::task::spawn_blocking(engine_native_win::list_active_audio_apps)
        .await
        .unwrap_or_default();
    Json(json!({ "ok": true, "apps": apps })).into_response()
}

async fn api_live_summarize(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<BenchmarkReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let tgt = body
        .and_then(|b| b.0.target_lang)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| st.pipeline_cfg.lock().target_language.clone());
    let lines = st.recent.lock().clone();
    Json(live_pro::summarize_live_lines(&st, &lines, &tgt).await).into_response()
}

async fn api_session_entries(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let entries = st.store.lock().get_entries(id).unwrap_or_default();
    Json(json!({ "ok": true, "session_id": id, "entries": entries })).into_response()
}

// ── Live Translate Pro Endpoints (Integrity, Repair, Benchmark, Memory, Worker Restart, Clear/Export) ──

#[derive(Deserialize, Default)]
struct VerifyModelsQuery {
    lang: Option<String>,
}

async fn api_models_verify(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<VerifyModelsQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let data_dir = st.data_dir.clone();
    let models = tokio::task::spawn_blocking(move || live_pro::verify_asr_models(&data_dir))
        .await
        .unwrap_or_default();
    let active_model = st.pipeline_cfg.lock().asr_model.clone();
    let req_lang = q
        .lang
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| st.pipeline_cfg.lock().asr_language.clone());
    let top_choices: Vec<Value> = engine_transcribe::choices_for_language(&req_lang)
        .into_iter()
        .map(|rec| {
            let kind = match rec.recommendation {
                engine_transcribe::RecommendationKind::Recommended => "recommended",
                engine_transcribe::RecommendationKind::Fastest => "fastest",
                engine_transcribe::RecommendationKind::MostAccurate => "most_accurate",
                engine_transcribe::RecommendationKind::Vocabulary => "vocabulary",
            };
            json!({ "id": rec.model.id, "kind": kind })
        })
        .collect();
    Json(json!({
        "ok": true,
        "active_model": active_model,
        "top_choices": top_choices,
        "models": models,
    }))
    .into_response()
}

#[derive(Deserialize)]
struct ModelRepairReq {
    model_id: String,
    action: Option<String>, // "clean" | "download" | "delete"
}

async fn api_models_repair(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<ModelRepairReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let data_dir = st.data_dir.clone();
    let mid = req.model_id.trim().to_string();
    let action = req.action.unwrap_or_else(|| "clean".into());

    if action == "delete" {
        // Cancel any active transfer first (Hex generation/delete safety!)
        if let Some(flag) = st.download_cancels.lock().remove(&mid) {
            flag.store(true, Ordering::SeqCst);
        }
        let d = data_dir.clone();
        let m = mid.clone();
        let freed = tokio::task::spawn_blocking(move || live_pro::delete_asr_model_local(&d, &m))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        return match freed {
            Ok(bytes) => {
                st.log_event(
                    "info",
                    "integrity",
                    format!("Deleted local speech model '{mid}' ({:.1} MB freed)", bytes as f64 / (1024.0 * 1024.0)),
                    None,
                    None,
                );
                Json(json!({
                    "ok": true,
                    "freed_bytes": bytes,
                    "models": live_pro::verify_asr_models(&st.data_dir),
                }))
                .into_response()
            }
            Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
        };
    }

    if action == "download" {
        // Cancel any previous transfer for this model, then start native Rust resumable multi-mirror download!
        if let Some(prev) = st.download_cancels.lock().remove(&mid) {
            prev.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        st.download_cancels.lock().insert(mid.clone(), cancel.clone());
        let st_bg = st.clone();
        let mid_bg = mid.clone();
        tokio::spawn(async move {
            live_pro::download_asr_model_native(st_bg.clone(), mid_bg.clone(), cancel).await;
            st_bg.download_cancels.lock().remove(&mid_bg);
        });
        return Json(json!({
            "ok": true,
            "downloading": true,
            "model_id": mid,
        }))
        .into_response();
    }

    let clean_res = {
        let d = data_dir.clone();
        let m = mid.clone();
        tokio::task::spawn_blocking(move || live_pro::clean_incomplete_asr_model(&d, &m))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    };

    let (removed, freed_bytes) = match clean_res {
        Ok(pair) => pair,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": e })),
            )
                .into_response();
        }
    };

    if removed > 0 {
        st.log_event(
            "info",
            "integrity",
            format!(
                "Cleaned {removed} incomplete file(s) for '{mid}' (freed {:.1} MB)",
                freed_bytes as f64 / (1024.0 * 1024.0)
            ),
            None,
            None,
        );
    }

    let updated = live_pro::verify_asr_models(&st.data_dir);
    Json(json!({
        "ok": true,
        "removed": removed,
        "freed_bytes": freed_bytes,
        "models": updated,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
struct BenchmarkReq {
    target_lang: Option<String>,
}

async fn api_translate_benchmark(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<BenchmarkReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let tgt = body
        .and_then(|b| b.0.target_lang)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| st.pipeline_cfg.lock().target_language.clone());
    let report = live_pro::run_translation_benchmark(&st, &tgt).await;
    Json(report).into_response()
}

async fn api_system_memory(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(live_pro::collect_memory_snapshot(&st).await).into_response()
}

async fn api_system_prereqs(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let ddir = st.data_dir.clone();
    let res = tokio::task::spawn_blocking(move || live_pro::detect_system_prereqs(&ddir))
        .await
        .unwrap_or_else(|_| json!({ "ok": false }));
    Json(res).into_response()
}

#[derive(Deserialize, Default)]
struct InstallVulkanReq {
    action: Option<String>, // "download" | "launch" | "winget" | "open_url"
}

async fn api_system_install_vulkan(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<InstallVulkanReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let action = body
        .and_then(|b| b.0.action)
        .unwrap_or_else(|| "download".into());

    match action.as_str() {
        "open_url" => {
            #[cfg(windows)]
            let _ = std::process::Command::new("cmd")
                .args(["/c", "start", "", live_pro::VULKAN_SDK_OFFICIAL_PAGE])
                .spawn();
            Json(json!({ "ok": true, "opened": live_pro::VULKAN_SDK_OFFICIAL_PAGE })).into_response()
        }
        "winget" => {
            #[cfg(windows)]
            let launched = std::process::Command::new("cmd")
                .args([
                    "/c",
                    "start",
                    "Vulkan SDK Setup",
                    "powershell",
                    "-NoExit",
                    "-Command",
                    "winget install --id KhronosGroup.VulkanSDK --accept-package-agreements --accept-source-agreements",
                ])
                .spawn()
                .is_ok();
            #[cfg(not(windows))]
            let launched = false;
            Json(json!({ "ok": launched, "mode": "winget" })).into_response()
        }
        "launch" => {
            let installer = live_pro::vulkan_installer_path(&st.data_dir);
            if !installer.is_file() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": "Installer not downloaded yet. Click Download Vulkan SDK first." })),
                )
                    .into_response();
            }
            #[cfg(windows)]
            let launched = std::process::Command::new("cmd")
                .args(["/c", "start", "", &installer.to_string_lossy()])
                .spawn()
                .is_ok();
            #[cfg(not(windows))]
            let launched = false;
            Json(json!({ "ok": launched, "launched": installer.to_string_lossy() })).into_response()
        }
        _ => {
            if let Some(prev) = st.download_cancels.lock().remove("vulkan-sdk") {
                prev.store(true, Ordering::SeqCst);
            }
            let cancel = Arc::new(AtomicBool::new(false));
            st.download_cancels
                .lock()
                .insert("vulkan-sdk".into(), cancel.clone());
            let st_bg = st.clone();
            tokio::spawn(async move {
                live_pro::download_vulkan_sdk_native(st_bg.clone(), cancel).await;
                st_bg.download_cancels.lock().remove("vulkan-sdk");
            });
            Json(json!({ "ok": true, "downloading": true, "model_id": "vulkan-sdk" })).into_response()
        }
    }
}

async fn api_models_found(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let found = tokio::task::spawn_blocking(engine_transcribe::scan_found_models)
        .await
        .unwrap_or_default();
    Json(json!({ "ok": true, "found": found })).into_response()
}

#[derive(Deserialize, Default)]
struct AddModelFileReq {
    path: Option<String>,
}

async fn api_models_add_file(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<AddModelFileReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let chosen_path = match body.and_then(|b| b.0.path).filter(|s| !s.trim().is_empty()) {
        Some(p) => p,
        None => {
            match tokio::task::spawn_blocking(engine_native_win::pick_gguf_file_interactive)
                .await
                .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())))
            {
                Ok(Some(p)) => p,
                Ok(None) => return Json(json!({ "ok": true, "cancelled": true })).into_response(),
                Err(e) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "ok": false, "error": e.to_string() })),
                    )
                        .into_response();
                }
            }
        }
    };
    let ddir = st.data_dir.clone();
    let pbuf = PathBuf::from(&chosen_path);
    match tokio::task::spawn_blocking(move || engine_transcribe::import_custom_model_file(&ddir, &pbuf))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(manifest) => {
            st.log_event(
                "info",
                "models",
                format!("Imported custom GGUF model '{}' ({})", manifest.name, manifest.architecture),
                Some(manifest.local_path.clone()),
                None,
            );
            Json(json!({
                "ok": true,
                "model": manifest,
                "models": live_pro::verify_asr_models(&st.data_dir),
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn api_models_delete_custom(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let ddir = st.data_dir.clone();
    let id_c = id.clone();
    match tokio::task::spawn_blocking(move || engine_transcribe::delete_custom_model(&ddir, &id_c))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(freed) => Json(json!({
            "ok": true,
            "freed_bytes": freed,
            "models": live_pro::verify_asr_models(&st.data_dir),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

async fn api_worker_restart(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    st.log_event(
        "info",
        "asr",
        "Reloading native Rust transcribe.cpp engine & clearing translation cache...",
        None,
        None,
    );
    st.translation_cache.lock().clear();
    let prev = st.transcribe.unload();
    let target = prev.or_else(|| {
        let m = st.pipeline_cfg.lock().asr_model.clone();
        (!m.is_empty()).then_some(m)
    });
    let mut reloaded = None;
    if let Some(mid) = target {
        let eng = st.transcribe.clone();
        let ddir = st.data_dir.clone();
        if let Ok(Ok(status)) =
            tokio::task::spawn_blocking(move || eng.load_model(&ddir, &mid)).await
        {
            reloaded = Some(status);
        }
    }
    Json(json!({
        "ok": true,
        "endpoint_url": "in-process://transcribe.cpp",
        "health": reloaded,
    }))
    .into_response()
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
    let running = cap.loopback.is_some() || cap.mic.is_some();
    if running {
        if let Some(mut old) = cap.loopback.take() {
            old.stop();
        }
        if let Some(mut old) = cap.mic.take() {
            old.stop();
        }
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
    let lines: Vec<LiveSubtitleLine> = st
        .recent
        .lock()
        .iter()
        .filter(|l| !l.partial && l.id != 0 && !l.original.trim().is_empty())
        .cloned()
        .collect();
    let content = live_pro::export_lines_format(&lines, &fmt);
    Json(json!({
        "ok": true,
        "format": fmt,
        "count": lines.len(),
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

// ── Read-Only MCP (Model Context Protocol) JSON-RPC 2.0 Handler (Hex pattern) ──

pub fn handle_mcp_request(store: &SeaVoiceStore, req: &Value) -> Value {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "serverInfo": { "name": "seavoice", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "tools": {} }
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": [
                    { "name": "list_sessions", "description": "List recorded SeaVoice sessions and meetings", "inputSchema": { "type": "object", "properties": { "limit": { "type": "integer" } } } },
                    { "name": "search_transcripts", "description": "BM25 full-text search across original & translated transcripts", "inputSchema": { "type": "object", "required": ["query"], "properties": { "query": { "type": "string" }, "limit": { "type": "integer" } } } },
                    { "name": "get_transcript", "description": "Get full Markdown transcript with chapters & You/Them turns", "inputSchema": { "type": "object", "required": ["session_id"], "properties": { "session_id": { "type": "integer" } } } }
                ]
            }
        }),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(json!({}));
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let text = match name {
                "list_sessions" => {
                    let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                    serde_json::to_string_pretty(&store.list_sessions(lim).unwrap_or_default())
                        .unwrap_or_default()
                }
                "search_transcripts" => {
                    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                    let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                    serde_json::to_string_pretty(&store.search_bm25(q, lim).unwrap_or_default())
                        .unwrap_or_default()
                }
                "get_transcript" => {
                    let sid = args.get("session_id").and_then(|v| v.as_i64()).unwrap_or(0);
                    let entries = store.get_entries(sid).unwrap_or_default();
                    let chapters = store.get_chapters(sid).unwrap_or_default();
                    render_markdown(&format!("Session #{sid}"), &entries, &chapters)
                }
                other => format!("Unknown tool: {other}"),
            };
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "content": [{ "type": "text", "text": text }] }
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") }
        }),
    }
}

pub fn run_mcp_stdio(store: &SeaVoiceStore) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(&line) {
            if val.get("id").is_none() {
                continue;
            }
            let resp = handle_mcp_request(store, &val);
            writeln!(stdout, "{resp}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_guard_blocks_dns_rebinding() {
        assert!(host_allowed(Some("127.0.0.1:8787"), false));
        assert!(host_allowed(Some("localhost:8787"), false));
        assert!(!host_allowed(Some("evil.example.com"), false));
        assert!(!host_allowed(Some("192.168.1.25:8787"), false));
        assert!(host_allowed(Some("192.168.1.25:8787"), true));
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

    #[test]
    fn worker_supervisor_discovers_dir_and_builds_colab_bootstrap() {
        let bs = worker_supervisor::build_colab_bootstrap(12);
        assert!(bs["colab_url"]
            .as_str()
            .unwrap()
            .starts_with("https://colab.research.google.com/create#"));
        assert!(bs["bootstrap_script"]
            .as_str()
            .unwrap()
            .contains("SEAVOICE_WORKER_TOKEN"));
        assert_eq!(bs["idle_minutes"].as_u64(), Some(12));
    }

    #[tokio::test]
    async fn settings_persist_and_meeting_summarizer_writes_chapters() {
        let dir = std::env::temp_dir().join(format!("seavoice_p5_{}", std::process::id()));
        let db = dir.join("p5.db");
        {
            let st = DaemonState::new(Some(db.clone()), false).unwrap();
            st.pipeline_cfg.lock().vocabulary = "SeaVoicePersistToken".into();
            features::save_persisted_settings(&st);

            let sid = st.store.lock().new_session("Standup", "meetings", 100.0).unwrap();
            st.store
                .lock()
                .add_entry(sid, 101.0, 2.0, "you", "en", "Ship Phase 5 today", "امروز فاز ۵ را منتشر می‌کنیم")
                .unwrap();
            let sum = features::summarize_meeting_session(&st, sid).await;
            assert_eq!(sum["ok"], true);
            assert!(!sum["summary"].as_str().unwrap_or("").trim().is_empty());
            assert_eq!(st.store.lock().get_chapters(sid).unwrap().len(), 1);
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
}
