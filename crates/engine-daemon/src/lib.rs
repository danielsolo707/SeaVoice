//! SeaVoice Live Engine Daemon:
//! - Axum HTTP + SSE server (OBS Browser Source RTL, LAN QR Companion, REST API)
//! - Real WASAPI dual-channel audio capture + live RMS/VAD telemetry SSE
//! - Real Windows DPAPI Credential Vault + OpenCode-compatible multi-provider translator
//! - Real SQLite WAL + FTS5 BM25 history & SRT/Markdown export
//! - Real AnkiConnect v6 client + Win32 Paste-at-Cursor + Local Model downloader
//! - Real read-only MCP (Model Context Protocol) JSON-RPC stdio server

pub mod features;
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
use engine_audio::{list_audio_devices, AudioTelemetry, CaptureSession, CapturedSegment};
use engine_core::{redact_secrets, HypothesisBuffer, MaxSpeechMode, SpeakerChannel};
use engine_local_models::{
    builtin_downloadable_catalog, DownloadProgress, InstalledModelRecord, LocalModelStore,
};
use engine_native_win::{
    bmp_to_png_bytes, capture_screen_region_bmp, default_app_rules, get_autostart_enabled,
    get_foreground_window_info, local_lan_ip, paste_text_at_cursor, pick_media_file_interactive,
    pick_screen_region_interactive, probe_local_hardware, run_windows_native_ocr_bmp,
    set_autostart_enabled, set_system_audio_ducking, AppAwareRule, GlobalHotkeyHandle,
    HoldToSpeakHandle, OcrFrameGate, ProviderCredential, SecureVault,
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
    collections::HashMap,
    convert::Infallible,
    io::{BufRead, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::{
        atomic::{AtomicBool, Ordering},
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OverlayPrefs {
    pub layout_mode: String, // "wrap" | "ellipsis" | "shrink" | "rollup"
    pub font_size: u32,
    pub opacity: f32,
    pub theme: String, // "sea" | "dune" | "mineral"
    pub mode: String,  // "day" | "dusk"
}

impl Default for OverlayPrefs {
    fn default() -> Self {
        Self {
            layout_mode: "rollup".into(),
            font_size: 17,
            opacity: 0.94,
            theme: "sea".into(),
            mode: "day".into(),
        }
    }
}

pub struct DaemonState {
    pub data_dir: PathBuf,
    pub store: Mutex<SeaVoiceStore>,
    pub vault: SecureVault,
    pub models: LocalModelStore,
    pub http: reqwest::Client,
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
    pub dictate_hotkey: Mutex<Option<GlobalHotkeyHandle>>,
    pub dictate_hold: Mutex<Option<HoldToSpeakHandle>>,
    pub dictate_active: Arc<AtomicBool>,
    pub last_pipeline_error: Mutex<Option<String>>,
    pub overlay_prefs: Mutex<OverlayPrefs>,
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

        let persisted = load_persisted_settings(&data_dir);
        let init_pipe = persisted
            .as_ref()
            .map(|s| s.pipeline.clone())
            .unwrap_or_default();
        let init_worker = persisted
            .as_ref()
            .map(|s| s.worker.clone())
            .unwrap_or_default();

        let state = Arc::new(Self {
            vault: SecureVault::new(data_dir.join("vault.json")),
            models: LocalModelStore::new(data_dir.join("models")),
            data_dir,
            store: Mutex::new(store),
            http,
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
            }),
            worker_mgr: Mutex::new(LocalWorkerManager::default()),
            llm_mgr: Mutex::new(LocalLlmServerManager::default()),
            worker_cfg: Mutex::new(init_worker),
            dictate_hotkey: Mutex::new(None),
            dictate_hold: Mutex::new(None),
            dictate_active: Arc::new(AtomicBool::new(false)),
            last_pipeline_error: Mutex::new(None),
            overlay_prefs: Mutex::new(OverlayPrefs::default()),
            allow_lan,
            port: Mutex::new(8787),
        });

        Ok(state)
    }

    pub fn record_and_broadcast(&self, line: LiveSubtitleLine) {
        if !line.partial {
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
                if recent.len() > 40 {
                    let overflow = recent.len() - 40;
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
        loop {
            match rx.recv().await {
                Ok(seg) => {
                    process_captured_segment(
                        &state,
                        seg,
                        &mut recent_them,
                        &mut hyp_them,
                        &mut hyp_you,
                    )
                    .await
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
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
    Json(probe_local_hardware()).into_response()
}

async fn api_devices(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(json!({ "devices": list_audio_devices() })).into_response()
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

    let thresh = req.energy_threshold.unwrap_or(0.015);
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

    let running = cap.loopback.is_some() || cap.mic.is_some();
    Json(json!({
        "running": running,
        "loopback_active": cap.loopback.is_some(),
        "mic_active": cap.mic.is_some(),
        "session_id": cap.active_session_id,
        "warnings": warnings,
    }))
    .into_response()
}

async fn api_live_stop(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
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
    if let Some(sid) = cap.active_session_id.take() {
        let _ = st.store.lock().end_session(sid, unix_now());
    }
    Json(json!({ "running": false })).into_response()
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

fn default_base_url(provider_id: &str) -> &'static str {
    match provider_id {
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
        _ => "http://127.0.0.1:11434/v1",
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

    let src = req.source_lang.as_deref().unwrap_or("auto");
    let mut sys = format!(
        "You are SeaVoice real-time translator. Translate naturally from {src} into {}. Output ONLY the translation.",
        req.target_lang
    );
    if let Some(g) = req.glossary.as_deref().filter(|s| !s.trim().is_empty()) {
        sys.push_str(&format!("\nVocabulary / Glossary: {g}"));
    }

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

    let mut builder = st.http.post(format!("{base}/chat/completions")).json(&body);
    if !api_key.is_empty() {
        builder = builder.bearer_auth(&api_key);
    }
    let resp = builder
        .send()
        .await
        .map_err(|e| redact_secrets(&e.to_string()))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("HTTP {status}: {}", redact_secrets(&body)));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    Ok(v["choices"][0]["message"]["content"]
        .as_str()
        .unwrap_or("")
        .trim()
        .to_string())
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
    let (local_running, local_pid, local_port, python_path) = {
        let mut mgr = st.worker_mgr.lock();
        let running = mgr.is_running();
        (
            running,
            mgr.pid(),
            mgr.port(),
            mgr.python_path
                .as_ref()
                .map(|p| p.to_string_lossy().into_owned()),
        )
    };
    let cfg = st.worker_cfg.lock().clone();
    let health = probe_worker_health(&st.http, &cfg.endpoint_url, &cfg.auth_token).await;
    Json(json!({
        "ok": true,
        "local_running": local_running,
        "local_pid": local_pid,
        "local_port": local_port,
        "python_path": python_path,
        "backend": cfg.backend,
        "endpoint_url": cfg.endpoint_url,
        "budget_cap_usd": cfg.budget_cap_usd,
        "idle_shutdown_min": cfg.idle_shutdown_min,
        "reachable": health.is_some(),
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

    // Poll /health for up to 6 seconds until the supervised Python CUDA worker is ready
    let mut health = None;
    for _ in 0..30 {
        if let Some(h) = probe_worker_health(&st.http, &url, &token).await {
            health = Some(h);
            break;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }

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
    let stopped_local = st.worker_mgr.lock().stop();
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
    let health = if url.is_empty() {
        None
    } else {
        probe_worker_health(&st.http, &url, &token).await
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
    let local_worker = st.worker_mgr.lock().is_running();
    let llm_running = st.llm_mgr.lock().is_running();
    let last_err = st.last_pipeline_error.lock().clone();

    let asr_ready = if cfg.asr_tier == "local" || cfg.asr_tier == "cloud-gpu" {
        local_worker || cfg.asr_tier == "cloud-gpu"
    } else {
        connected.iter().any(|id| id == &cfg.asr_provider_id)
    };
    let mt_ready = if cfg.translation_provider_id == "local-gguf" {
        llm_running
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
    Json(json!({ "ok": true, "prefs": prefs })).into_response()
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
                            .map(|p| p.join("reference-repos").join("MuseTalk"))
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
        .layer(cors)
        .with_state(state)
}

pub async fn serve(addr: SocketAddr, state: Arc<DaemonState>) -> std::io::Result<()> {
    *state.port.lock() = addr.port();
    spawn_live_pipeline(state.clone());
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
        let cfg = PipelineConfig::default();
        let asr = pipeline::transcribe_wav_bytes(
            &state.http,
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
            assert!(sum["summary"].as_str().unwrap().contains("Meeting Highlights"));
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
}
