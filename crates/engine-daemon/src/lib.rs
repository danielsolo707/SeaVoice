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
pub mod watchdog;
pub mod worker_supervisor;
pub mod ws_asr;

mod auth;
mod handlers_core;
mod handlers_extra;
mod handlers_system;
mod local_providers;
mod mcp;
mod providers_api;

pub use auth::*;
pub(crate) use handlers_core::*;
pub(crate) use handlers_extra::*;
pub(crate) use handlers_system::*;
pub use local_providers::DiscoveredLocalModel;
pub(crate) use local_providers::*;
pub use mcp::*;
pub(crate) use providers_api::*;
pub use watchdog::{
    install_panic_hook, perform_recovery, BreakerState, CircuitBreaker, WatchdogState,
};

use axum::{
    extract::{Path as AxumPath, Query, Request, State},
    http::{header, HeaderMap, HeaderName, HeaderValue, Method, StatusCode},
    middleware::Next,
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Json, Response,
    },
    routing::{delete, get, post, put},
    Router,
};
use engine_audio::{
    list_audio_devices, AudioDeviceInfo, AudioTelemetry, CaptureSession, CapturedSegment,
};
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
use engine_storage::{render_markdown, render_srt_opts, SeaVoiceStore};
use features::{load_persisted_settings, save_persisted_settings};
use futures_util::stream::Stream;
use parking_lot::Mutex;
use pipeline::{process_captured_segment, PipelineConfig};
use qrcode::render::svg;
use qrcode::QrCode;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{HashMap, VecDeque},
    convert::Infallible,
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
use worker_supervisor::{discover_llama_server, LocalLlmServerManager, WorkerRuntimeConfig};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveSubtitleLine {
    pub id: u64,
    pub speaker: String,
    pub original: String,
    pub translation: String,
    pub lang: String,
    pub partial: bool,
}

/// Health/failover bookkeeping for one translation route (provider+model+variant).
/// `fail_streak` counts consecutive lines the route failed to serve; at the
/// configured threshold (default 4) a successful fallback is promoted to primary.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RouteHealth {
    pub fail_streak: u32,
    /// Unix seconds until which this route is skipped (0 = not cooling down).
    pub cooldown_until: f64,
    pub cooldown_kind: String,
    pub last_error: Option<String>,
    pub last_failure_ts: f64,
    pub last_success_ts: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromotionRecord {
    pub from_provider_id: String,
    pub from_model: String,
    pub to_provider_id: String,
    pub to_model: String,
    pub ts: f64,
}

/// A finalized utterance whose translation is queued or in flight. Kept in
/// `DaemonState::live_pending` so a model/config switch (or auto-promotion) can
/// re-dispatch it with the new config instead of stranding it as `Streaming...`.
pub struct PendingTranslation {
    pub utterance_id: u64,
    pub speaker: String,
    pub channel_you: bool,
    pub original: String,
    pub source_lang: String,
    pub duration_sec: f64,
    pub token: u64,
    pub config_gen: u64,
    pub enqueued_at: f64,
    pub owner: std::sync::Weak<()>,
    pub sem: Arc<tokio::sync::Semaphore>,
    pub context: Arc<parking_lot::Mutex<pipeline::OrderedContextBuffer>>,
}

pub struct LiveCaptureHandles {
    pub loopback: Option<CaptureSession>,
    #[cfg(windows)]
    pub process_loopback: Option<engine_native_win::ProcessLoopbackSession>,
    pub mic: Option<CaptureSession>,
    pub active_session_id: Option<i64>,
    pub target_app: Option<String>,
    pub capture_mode: String,
    pub paused: bool,
    pub last_loopback_device: Option<String>,
    pub last_mic_device: Option<String>,
    pub last_include_loopback: bool,
    pub last_include_mic: bool,
    pub last_vad_mode: String,
    pub last_mode: String,
    pub last_energy_threshold: f32,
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
    p.opacity = if p.opacity.is_finite() {
        p.opacity.clamp(0.1, 1.0)
    } else {
        0.96
    };
    p.glass_tint = if p.glass_tint.is_finite() {
        p.glass_tint.clamp(0.0, 0.95)
    } else {
        0.76
    };
    p.auto_hide_sec = p.auto_hide_sec.min(120);
    p.original_color = sanitize_css_color(&p.original_color);
    p.translation_color = sanitize_css_color(&p.translation_color);
    p.original_bg = sanitize_css_color(&p.original_bg);
    p.translation_bg = sanitize_css_color(&p.translation_bg);
    p.original_font_size = p.original_font_size.map(|v| v.clamp(10, 48));
    p.translation_font_size = p.translation_font_size.map(|v| v.clamp(12, 56));
    p.original_opacity = p
        .original_opacity
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.15, 1.0));
    p.translation_opacity = p
        .translation_opacity
        .filter(|v| v.is_finite())
        .map(|v| v.clamp(0.15, 1.0));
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

/// Build a redirect policy that blocks SSRF/metadata targets and caps redirect hops.
/// `allow_loopback` is true only for the local HTTP client (local providers); the
/// general cloud client must never be redirected to loopback endpoints.
fn redirect_policy(allow_loopback: bool) -> reqwest::redirect::Policy {
    const MAX_REDIRECTS: usize = 5;
    reqwest::redirect::Policy::custom(move |attempt| {
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error("too many redirects");
        }
        let url = attempt.url();
        if !matches!(url.scheme(), "http" | "https") {
            return attempt.error("blocked non-http redirect target");
        }
        let raw = url.as_str();
        if engine_providers::is_ssrf_blocked_url(raw) {
            return attempt
                .error("blocked unsafe redirect target (metadata or link-local address)");
        }
        if !allow_loopback && crate::is_loopback_url(raw) {
            return attempt.error("blocked redirect to loopback address");
        }
        attempt.follow()
    })
}

pub struct DaemonState {
    pub data_dir: PathBuf,
    pub store: Mutex<SeaVoiceStore>,
    pub vault: SecureVault,
    pub vault_v2: Arc<engine_providers::VaultV2>,
    pub catalog: Arc<engine_providers::CatalogStore>,
    pub oauth: Arc<engine_providers::OAuthManager>,
    pub provider_events_tx: broadcast::Sender<Value>,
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
    pub lmstudio_server_started_by_us: AtomicBool,
    pub lmstudio_model_loaded_by_us: Mutex<Option<String>>,
    /// Serializes LM Studio load/unload calls so concurrent clicks never race.
    pub lmstudio_op_lock: tokio::sync::Mutex<()>,
    /// Serializes built-in `llama-server` (`local-gguf`) start/switch calls.
    pub llm_op_lock: tokio::sync::Mutex<()>,
    pub shutting_down: AtomicBool,
    pub translation_cache: Mutex<LruTranslationCache>,
    pub live_reset_gen: AtomicU64,
    /// Watch mirror of `live_reset_gen` so in-flight translation futures can
    /// abort promptly (select) instead of waiting for the next SSE chunk.
    pub live_reset_watch: tokio::sync::watch::Sender<u64>,
    /// Bumped whenever the translation route config changes (manual switch via
    /// settings/connect or auto-promotion). In-flight/queued dispatches racing
    /// on this watch abort and re-dispatch under the new config.
    pub config_gen: AtomicU64,
    pub config_gen_watch: tokio::sync::watch::Sender<u64>,
    /// Per-route fail streaks / cooldowns, keyed by `route_health_key`.
    pub route_health: Mutex<HashMap<String, RouteHealth>>,
    /// Routes detected as unavailable / removed / deprecated via catalog sync or HTTP 404.
    /// Keyed by `"provider_id|model"`.
    pub unavailable_routes: Mutex<HashMap<String, String>>,
    pub promotions_count: AtomicU64,
    pub last_promotion: Mutex<Option<PromotionRecord>>,
    pub promotion_history: Mutex<VecDeque<PromotionRecord>>,
    /// Global monotonic dispatch token source (never reused, ABA-free).
    pub live_dispatch_counter: AtomicU64,
    /// Latest dispatch token per utterance_id; only the newest dispatch may
    /// finalize (single DB row + broadcast) for that line.
    pub live_dispatch_seq: Mutex<HashMap<u64, u64>>,
    /// Finalized utterances awaiting/in translation, for switch reconciliation.
    pub live_pending: Mutex<HashMap<u64, PendingTranslation>>,
    pub live_queue_depth: AtomicU64,
    pub cooldown_skips: AtomicU64,
    pub failover_hops: AtomicU64,
    pub live_state_seq: AtomicU64,
    pub watchdog: WatchdogState,
    pub diarizer: Arc<engine_diarize::SpeakerEmbedder>,
    pub diarize_clusterer: Mutex<engine_diarize::SessionClusterer>,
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
        let (provider_events_tx, _) = broadcast::channel(64);
        let http = reqwest::Client::builder()
            .user_agent("SeaVoice/0.1")
            .timeout(Duration::from_secs(20))
            .redirect(redirect_policy(false))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        let local_http = reqwest::Client::builder()
            .user_agent("SeaVoice/0.1")
            .no_proxy()
            .timeout(Duration::from_secs(20))
            .redirect(redirect_policy(true))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        let persisted = load_persisted_settings(&data_dir);
        let mut init_pipe = persisted
            .as_ref()
            .map(|s| s.pipeline.clone())
            .unwrap_or_default();
        // Repair legacy configs (e.g. a fallback chain containing only the
        // primary itself) so the first live line already has a real fallback.
        init_pipe.fallback_chain = pipeline::normalize_fallback_chain(&init_pipe);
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
        let watchdog = WatchdogState::new(data_dir.clone());
        let unclean_prev = watchdog.unclean_exit_detected.load(Ordering::Relaxed);
        let vault_v2 = Arc::new(engine_providers::VaultV2::open(&data_dir));
        let catalog = Arc::new(engine_providers::CatalogStore::open(&data_dir, None));
        let oauth = Arc::new(engine_providers::OAuthManager::new());
        let init_sens = engine_diarize::ClusterSensitivity::from_mode_str(
            &init_pipe.diarization_sensitivity,
        );
        let state = Arc::new(Self {
            vault: SecureVault::new(data_dir.join("vault.json")),
            vault_v2,
            catalog,
            oauth,
            provider_events_tx,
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
                paused: false,
                last_loopback_device: None,
                last_mic_device: None,
                last_include_loopback: true,
                last_include_mic: false,
                last_vad_mode: "auto".into(),
                last_mode: "live".into(),
                last_energy_threshold: 0.006,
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
            lmstudio_server_started_by_us: AtomicBool::new(false),
            lmstudio_model_loaded_by_us: Mutex::new(None),
            lmstudio_op_lock: tokio::sync::Mutex::new(()),
            llm_op_lock: tokio::sync::Mutex::new(()),
            shutting_down: AtomicBool::new(false),
            translation_cache: Mutex::new(LruTranslationCache::new(256)),
            live_reset_gen: AtomicU64::new(0),
            live_reset_watch: tokio::sync::watch::channel(0).0,
            config_gen: AtomicU64::new(0),
            config_gen_watch: tokio::sync::watch::channel(0).0,
            route_health: Mutex::new(HashMap::new()),
            unavailable_routes: Mutex::new(HashMap::new()),
            promotions_count: AtomicU64::new(0),
            last_promotion: Mutex::new(None),
            promotion_history: Mutex::new(VecDeque::new()),
            live_dispatch_counter: AtomicU64::new(0),
            live_dispatch_seq: Mutex::new(HashMap::new()),
            live_pending: Mutex::new(HashMap::new()),
            live_queue_depth: AtomicU64::new(0),
            cooldown_skips: AtomicU64::new(0),
            failover_hops: AtomicU64::new(0),
            live_state_seq: AtomicU64::new(0),
            watchdog,
            diarizer: Arc::new(engine_diarize::SpeakerEmbedder::new()),
            diarize_clusterer: Mutex::new(engine_diarize::SessionClusterer::new(None, init_sens)),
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

        if unclean_prev {
            state.log_event(
                "warn",
                "watchdog",
                "Previous session exited unexpectedly — recovery guard activated",
                None,
                Some("Review System → Diagnostics or press Recover if needed.".into()),
            );
        }

        let prereq = live_pro::detect_system_prereqs(&state.data_dir);
        if let Some(warn_msg) = prereq["warning_message"].as_str() {
            state.log_event(
                "info",
                "runtime",
                warn_msg.to_string(),
                None,
                Some("Open Settings → Local AI to inspect Runtime & Hardware status.".into()),
            );
        }

        Ok(state)
    }

    pub fn touch_last_speech(&self) {
        self.last_speech_epoch
            .store(unix_now() as u64, Ordering::Relaxed);
    }

    pub fn is_live_paused(&self) -> bool {
        self.capture.lock().paused
    }

    /// Snapshot of active background processes/resources owned by SeaVoice,
    /// shown in the exit confirmation dialog.
    pub fn shutdown_summary(&self) -> Value {
        let listening = {
            let cap = self.capture.lock();
            cap.loopback.is_some() || cap.mic.is_some() || {
                #[cfg(windows)]
                {
                    cap.process_loopback.is_some()
                }
                #[cfg(not(windows))]
                {
                    false
                }
            }
        };
        let eng = self.transcribe.status();
        let active_downloads = self.download_cancels.lock().len();
        let llama_server_running = self.llm_mgr.lock().is_running();
        let lmstudio_model = self.lmstudio_model_loaded_by_us.lock().clone();
        let lmstudio_server = self.lmstudio_server_started_by_us.load(Ordering::Relaxed);

        json!({
            "listening": listening,
            "active_downloads": active_downloads,
            "asr_model": eng.model_id,
            "vad_loaded": eng.vad_loaded,
            "llama_server_running": llama_server_running,
            "lmstudio_model_loaded_by_us": lmstudio_model,
            "lmstudio_server_started_by_us": lmstudio_server,
        })
    }

    /// Idempotently stop every background capture, download, subprocess, GPU model,
    /// and LM Studio server/model started by SeaVoice.
    pub fn shutdown_all(&self) {
        if self
            .shutting_down
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        tracing::info!("SeaVoice shutting down all background processes and resources...");

        // 1. Cancel all in-flight downloads.
        {
            let mut cancels = self.download_cancels.lock();
            for (_, flag) in cancels.drain() {
                flag.store(true, Ordering::SeqCst);
            }
        }

        // 2. Stop active audio capture threads, close SQLite session, and persist live transcript.
        let had_capture = {
            let mut cap = self.capture.lock();
            let active = cap.loopback.is_some() || cap.mic.is_some() || {
                #[cfg(windows)]
                {
                    cap.process_loopback.is_some()
                }
                #[cfg(not(windows))]
                {
                    false
                }
            };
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
            cap.target_app = None;
            if let Some(sid) = cap.active_session_id.take() {
                let retain = self.pipeline_cfg.lock().retain_voiceprints;
                let store = self.store.lock();
                let _ = store.end_session(sid, unix_now());
                if !retain {
                    let _ = store.clear_session_voice_data(sid);
                }
                drop(store);
                self.diarize_clusterer.lock().reset(None);
            }
            active
        };
        if had_capture && !self.pipeline_cfg.lock().privacy_mode {
            let lines = self.recent.lock().clone();
            let _ = live_pro::save_live_session_bundle(&self.data_dir, &lines);
        }

        // 3. Stop supervised llama-server subprocess (Win32 Job Object).
        let _ = self.llm_mgr.lock().stop();

        // 4. Unload in-process transcribe.cpp ASR model and Silero VAD (frees GPU VRAM).
        let _ = self.transcribe.unload_all();

        // 5. Flush persisted settings atomically & clear crash sentinel so next boot knows exit was clean.
        save_persisted_settings(self);
        self.watchdog.clear_sentinel();

        // 6. Release any LM Studio model/server that SeaVoice itself started or loaded
        //    (bounded timeout so exit can never hang if lms.exe stalls).
        let lm_model = self.lmstudio_model_loaded_by_us.lock().take();
        let stop_lm_server = self
            .lmstudio_server_started_by_us
            .swap(false, Ordering::SeqCst);
        if lm_model.is_some() || stop_lm_server {
            if let Some(lms) = discover_lms_cli() {
                if let Some(m) = lm_model {
                    let _ = run_lms_hidden_timeout(&lms, &["unload", &m], Duration::from_secs(4));
                }
                if stop_lm_server {
                    let _ =
                        run_lms_hidden_timeout(&lms, &["server", "stop"], Duration::from_secs(4));
                }
            }
        }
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
                let _ = self.store.lock().add_entry_with_speaker_id(
                    session_id,
                    unix_now(),
                    dur,
                    &line.speaker,
                    engine_storage::parse_speaker_id(&line.speaker),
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

    pub fn config_gen(&self) -> u64 {
        self.config_gen.load(Ordering::Relaxed)
    }

    /// Bump the config generation and wake every dispatcher racing on the watch.
    /// Called on manual model switches and on auto-promotion.
    pub fn bump_config_gen(&self) -> u64 {
        let g = self.config_gen.fetch_add(1, Ordering::Relaxed) + 1;
        // send_modify, not send: with zero live receivers `send` errors WITHOUT
        // updating the value, desyncing the channel from the atomic and
        // wedging every later subscribe-based wait in a spin loop.
        self.config_gen_watch.send_modify(|v| *v = g);
        g
    }

    pub fn bump_live_reset_gen(&self) -> u64 {
        let g = self.live_reset_gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.live_reset_watch.send_modify(|v| *v = g);
        g
    }

    /// Claim the next globally unique dispatch token for an utterance. Only the
    /// holder of the latest token may finalize the line (one DB row, one final broadcast).
    pub fn next_dispatch_token(&self, utterance_id: u64) -> u64 {
        let token = self.live_dispatch_counter.fetch_add(1, Ordering::Relaxed) + 1;
        self.live_dispatch_seq.lock().insert(utterance_id, token);
        token
    }

    pub fn is_current_dispatch(&self, utterance_id: u64, token: u64) -> bool {
        self.live_dispatch_seq
            .lock()
            .get(&utterance_id)
            .copied()
            .unwrap_or(0)
            == token
    }

    pub fn release_dispatch_token(&self, utterance_id: u64, token: u64) {
        let mut map = self.live_dispatch_seq.lock();
        if map.get(&utterance_id).copied() == Some(token) {
            map.remove(&utterance_id);
        }
    }

    pub fn record_promotion(&self, rec: PromotionRecord) {
        *self.last_promotion.lock() = Some(rec.clone());
        let mut hist = self.promotion_history.lock();
        hist.push_front(rec);
        while hist.len() > 20 {
            hist.pop_back();
        }
    }

    pub fn route_health_get(&self, key: &str) -> RouteHealth {
        self.route_health
            .lock()
            .get(key)
            .cloned()
            .unwrap_or_default()
    }

    pub fn record_route_success(&self, key: &str) {
        let mut health = self.route_health.lock();
        let h = health.entry(key.to_string()).or_default();
        h.fail_streak = 0;
        h.cooldown_until = 0.0;
        h.cooldown_kind.clear();
        h.last_success_ts = unix_now();
    }

    /// Increment the fail streak for a route failure. `cooldown_secs == 0`
    /// records the failure without skipping the route (used for the first
    /// `promote_after_failures - 1` temporary-failover attempts).
    pub fn record_route_failure(&self, key: &str, error: &str, cooldown_secs: u64, kind: &str) -> u32 {
        let mut health = self.route_health.lock();
        let h = health.entry(key.to_string()).or_default();
        h.fail_streak = h.fail_streak.saturating_add(1);
        let streak = h.fail_streak;
        h.last_error = Some(redact_secrets(error));
        h.last_failure_ts = unix_now();
        if cooldown_secs > 0 {
            h.cooldown_until = unix_now() + cooldown_secs as f64;
            h.cooldown_kind = kind.to_string();
        }
        streak
    }

    pub fn set_route_cooldown(&self, key: &str, kind: &str, cooldown_secs: u64, error: Option<String>) {
        let mut health = self.route_health.lock();
        let h = health.entry(key.to_string()).or_default();
        h.cooldown_until = unix_now() + cooldown_secs as f64;
        h.cooldown_kind = kind.to_string();
        if let Some(e) = error {
            h.last_error = Some(redact_secrets(&e));
            h.last_failure_ts = unix_now();
        }
    }

    pub fn reset_route_streak(&self, key: &str) {
        if let Some(h) = self.route_health.lock().get_mut(key) {
            h.fail_streak = 0;
        }
    }

    pub fn route_in_cooldown(&self, key: &str) -> bool {
        let h = self.route_health_get(key);
        h.cooldown_until > unix_now()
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
                speaker_id: engine_storage::parse_speaker_id(&l.speaker),
                speaker: l.speaker,
                lang: l.lang,
                original: l.original,
                translation: l.translation,
            })
            .collect()
    }
}

pub fn spawn_live_pipeline(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        let mut backoff_ms = 50u64;
        loop {
            if state.shutting_down.load(Ordering::Relaxed) {
                break;
            }
            if !state.watchdog.pipeline_breaker.lock().allow() {
                state.watchdog.mark_error(
                    "pipeline",
                    "crashed",
                    "Pipeline circuit breaker open; waiting for cooldown",
                );
                tokio::time::sleep(Duration::from_secs(2)).await;
                continue;
            }
            state.watchdog.heartbeat("pipeline", "healthy");
            let st_run = state.clone();
            let handle = tokio::spawn(async move {
                run_live_pipeline_inner(st_run).await;
            });
            match handle.await {
                Ok(()) => break, // broadcast channel closed cleanly
                Err(join_err) => {
                    if state.shutting_down.load(Ordering::Relaxed) {
                        break;
                    }
                    let msg = if join_err.is_panic() {
                        "Live pipeline task panicked — restarting automatically".to_string()
                    } else {
                        format!("Live pipeline task aborted: {join_err}")
                    };
                    state.watchdog.record_panic("pipeline", msg.clone());
                    let bstate = state.watchdog.pipeline_breaker.lock().record_failure();
                    state.log_event(
                        "error",
                        "watchdog",
                        msg,
                        Some(format!(
                            "Circuit breaker: {bstate:?}, retry in {backoff_ms}ms"
                        )),
                        Some("SeaVoice restarted the live pipeline automatically.".into()),
                    );
                    state.watchdog.record_recovery("pipeline");
                    tokio::time::sleep(Duration::from_millis(backoff_ms)).await;
                    backoff_ms = (backoff_ms * 3).min(5_000);
                }
            }
        }
    });
}

async fn run_live_pipeline_inner(state: Arc<DaemonState>) {
    let mut rx = state.segment_tx.subscribe();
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
    let mut pending_batch: VecDeque<CapturedSegment> = VecDeque::new();
    loop {
        let next_seg = if let Some(queued) = pending_batch.pop_front() {
            Ok(queued)
        } else {
            rx.recv().await
        };
        match next_seg {
            Ok(mut seg) => {
                // Coalesce immediately available queued segments so stale partial snapshots
                // never create a multi-second ASR backlog while preserving EVERY finalized
                // segment in strict order.
                loop {
                    match rx.try_recv() {
                        Ok(newer) => pending_batch.push_back(newer),
                        Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                            tracing::warn!(
                                "Live ASR pipeline lagged and dropped {skipped} audio segment(s)"
                            );
                            hyp_them.reset();
                            hyp_you.reset();
                            break;
                        }
                        Err(_) => break,
                    }
                }
                if seg.partial {
                    let superseded = pending_batch
                        .iter()
                        .any(|later| later.channel == seg.channel);
                    if superseded {
                        continue;
                    }
                }
                // Drop stale partial segments queued right before a Pause.
                if seg.partial && state.is_live_paused() {
                    continue;
                }
                state.watchdog.heartbeat("pipeline", "healthy");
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
                    last_tgt = cur_tgt;
                    last_preset = cur_preset;
                    last_custom = cur_custom;
                    context_pairs.lock().clear();
                }
                // Ensure quiet microphone segments are gently normalized before VAD/ASR.
                if seg.channel == SpeakerChannel::You {
                    engine_audio::normalize_mic_segment(&mut seg.samples);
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
                .await;
                state.watchdog.pipeline_breaker.lock().record_success();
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
}

/// Active Hang / Stall / Memory Watchdog:
/// - Every 3s: cancels stalled ASR inference (>30s), detects dead audio capture threads.
/// - Every 20s: monitors RSS + GPU VRAM while idle and clears cached translations near memory ceiling.
pub fn spawn_worker_watchdog(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        let mut tick = 0u64;
        loop {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if state.shutting_down.load(Ordering::Relaxed) {
                break;
            }
            tick = tick.wrapping_add(1);
            let _actions = state
                .watchdog
                .check_stalls(&state, watchdog::ASR_STALL_TIMEOUT_MS);

            if tick % 7 != 0 || state.bootstrap_in_progress.load(Ordering::Relaxed) {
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
        .allow_origin(AllowOrigin::predicate(
            move |origin: &HeaderValue, _parts| {
                origin
                    .to_str()
                    .map(|o| origin_allowed(o, allow_lan))
                    .unwrap_or(false)
            },
        ))
        .allow_methods([
            Method::GET,
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::OPTIONS,
        ])
        .allow_headers([
            header::CONTENT_TYPE,
            header::AUTHORIZATION,
            header::RANGE,
            HeaderName::from_static(DAEMON_TOKEN_HEADER),
            HeaderName::from_static("mcp-protocol-version"),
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
        .route("/api/live/pause", post(api_live_pause))
        .route("/api/live/resume", post(api_live_resume))
        .route("/api/live/stop", post(api_live_stop))
        .route("/api/live/status", get(api_live_status))
        .route("/api/stream", get(providers_api::api_stream_mux))
        .route("/api/telemetry", get(api_telemetry))
        .route("/api/state", get(api_state))
        .route("/api/publish", post(api_publish))
        .route("/api/events", get(api_events))
        .route("/api/sessions", get(api_sessions))
        .route("/api/sessions/prune", post(api_sessions_prune))
        .route(
            "/api/sessions/{id}",
            axum::routing::patch(api_session_rename).delete(api_session_delete),
        )
        .route(
            "/api/sessions/{id}/voice-data",
            delete(api_session_voice_data_delete),
        )
        .route("/api/sessions/{id}/speakers", get(api_session_speakers))
        .route(
            "/api/sessions/{id}/speakers/{speaker_id}",
            axum::routing::patch(api_session_speaker_update),
        )
        .route(
            "/api/sessions/{id}/speakers/merge",
            post(api_session_speakers_merge),
        )
        .route("/api/sessions/{id}/export", get(api_session_export))
        .route("/api/search", get(api_search))
        .route("/api/app-rules", get(api_app_rules))
        .route("/api/vault/providers", get(api_vault_list))
        .route("/api/vault/connect", post(api_vault_connect))
        .route("/api/vault/providers/{id}", delete(api_vault_delete))
        .route("/api/catalog/status", get(api_catalog_status))
        .route("/api/catalog/refresh", post(api_catalog_refresh))
        .route("/api/catalog/providers", get(api_catalog_providers))
        .route(
            "/api/catalog/providers/{id}",
            get(api_catalog_provider_detail),
        )
        .route(
            "/api/catalog/providers/{id}/models",
            get(api_catalog_provider_models),
        )
        .route("/api/catalog/models/search", get(api_catalog_models_search))
        .route(
            "/api/vault/v2/accounts",
            get(api_vault_v2_list).post(api_vault_v2_upsert),
        )
        .route(
            "/api/vault/v2/accounts/{id}",
            delete(api_vault_v2_delete).patch(api_vault_v2_patch),
        )
        .route(
            "/api/vault/v2/accounts/{id}/activate",
            post(api_vault_v2_activate),
        )
        .route(
            "/api/providers/custom",
            get(api_custom_providers_list).post(api_custom_provider_create),
        )
        .route(
            "/api/providers/custom/{id}",
            put(api_custom_provider_update).delete(api_custom_provider_delete),
        )
        .route("/api/providers/test", post(api_provider_test))
        .route(
            "/api/providers/discover-models",
            post(api_provider_discover_models),
        )
        .route("/api/providers/config/export", get(api_providers_export))
        .route("/api/providers/config/import", post(api_providers_import))
        .route("/api/providers/events", get(api_providers_events))
        .route("/api/oauth/presets", get(api_oauth_presets))
        .route("/api/oauth/start", post(api_oauth_start))
        .route("/api/oauth/status/{attempt}", get(api_oauth_status))
        .route("/api/oauth/paste", post(api_oauth_paste))
        .route("/api/oauth/cancel/{attempt}", post(api_oauth_cancel))
        .route(
            "/api/models/prefs",
            get(api_model_prefs_get).put(api_model_prefs_put),
        )
        .route("/api/models/prefs/bulk", post(api_model_prefs_bulk))
        .route("/api/usage/summary", get(api_usage_summary))
        .route("/api/usage/events", get(api_usage_events))
        .route("/api/translate", post(api_translate))
        .route("/api/translate/batch", post(api_translate_batch))
        .route("/api/lookup", post(api_lookup))
        .route("/api/anki/test", post(api_anki_test))
        .route("/api/anki/add", post(api_anki_add))
        .route(
            "/api/pipeline/config",
            get(api_pipeline_get).post(api_pipeline_set),
        )
        .route("/api/pipeline/diagnostics", get(api_pipeline_diagnostics))
        .route("/api/local/providers", get(api_local_providers))
        .route(
            "/api/local/providers/connect",
            post(api_local_provider_connect),
        )
        .route(
            "/api/local/providers/unload",
            post(api_local_provider_unload),
        )
        .route("/api/local/bootstrap", post(api_local_bootstrap))
        .route("/api/asr/load", post(api_asr_load))
        .route("/api/asr/unload", post(api_asr_unload))
        .route("/api/diagnostics/logs", get(api_diagnostics_logs))
        .route("/api/diagnostics/clear", post(api_diagnostics_clear))
        .route(
            "/api/overlay/prefs",
            get(api_overlay_prefs_get).post(api_overlay_prefs_set),
        )
        .route("/api/models/installed", get(api_models_installed))
        .route("/api/models/catalog", get(api_models_catalog))
        .route("/api/models/download", post(api_models_download))
        .route("/api/models/cancel/{id}", post(api_models_cancel))
        .route("/api/models/progress", get(api_models_progress))
        .route("/api/audio/duck", post(api_audio_duck))
        .route(
            "/api/system/autostart",
            get(api_autostart_get).post(api_autostart_set),
        )
        .route("/api/system/pick-file", post(api_system_pick_file))
        .route("/api/llm/status", get(api_llm_status))
        .route("/api/llm/start", post(api_llm_start))
        .route("/api/llm/stop", post(api_llm_stop))
        .route("/api/media/file", get(api_media_file))
        .route("/api/worker/status", get(api_worker_status))
        .route("/api/models/verify", get(api_models_verify))
        .route("/api/models/repair", post(api_models_repair))
        .route("/api/models/found", get(api_models_found))
        .route("/api/models/manager", get(api_models_manager))
        .route("/api/models/local/{id}", delete(api_models_delete_local))
        .route("/api/models/download-url", post(api_models_download_url))
        .route("/api/models/import-llm", post(api_models_import_llm))
        .route("/api/models/open-folder", post(api_models_open_folder))
        .route("/api/models/clean-partials", post(api_models_clean_partials))
        .route("/api/models/add-file", post(api_models_add_file))
        .route("/api/models/custom/{id}", delete(api_models_delete_custom))
        .route("/api/system/prereqs", get(api_system_prereqs))
        .route(
            "/api/system/verify-runtime",
            post(api_system_verify_runtime),
        )
        .route("/api/translate/benchmark", post(api_translate_benchmark))
        .route("/api/system/memory", get(api_system_memory))
        .route("/api/system/watchdog", get(watchdog::api_system_watchdog))
        .route("/api/system/recover", post(watchdog::api_system_recover))
        .route("/api/worker/restart", post(api_worker_restart))
        .route("/api/live/clear", post(api_live_clear))
        .route("/api/live/retranslate", post(api_live_retranslate))
        .route("/api/live/export", get(api_live_export))
        .route("/api/live/summarize", post(api_live_summarize))
        .route("/api/audio/apps", get(api_audio_apps))
        .route("/api/sessions/{id}/entries", get(api_session_entries))
        .route(
            "/mcp",
            post(api_mcp_http_post)
                .get(api_mcp_http_get)
                .delete(api_mcp_http_delete)
                .layer(axum::extract::DefaultBodyLimit::max(
                    engine_mcp::MAX_RPC_LINE_BYTES,
                )),
        )
        .route("/api/mcp/info", get(api_mcp_info))
        .route("/api/mcp/http-toggle", post(api_mcp_http_toggle))
        .route("/api/mcp/self-check", post(api_mcp_self_check))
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
    st.live_pending.lock().clear();
    st.live_dispatch_seq.lock().clear();
    // Do NOT reset `diarize_clusterer` mid-session: clearing subtitles must keep
    // in-session speaker IDs distinct so subsequent utterances do not collide with spk:1.
    st.bump_live_reset_gen();
    let _ = st.tx.send(LiveSubtitleLine {
        id: 0,
        speaker: "system".into(),
        original: String::new(),
        translation: String::new(),
        lang: "clear".into(),
        partial: false,
    });
}

pub fn finalize_recent_partials(st: &DaemonState) {
    let updated: Vec<LiveSubtitleLine> = {
        let mut recent = st.recent.lock();
        let mut out = Vec::new();
        for l in recent.iter_mut() {
            if l.partial {
                l.partial = false;
                out.push(l.clone());
            }
        }
        out
    };
    for line in updated {
        let _ = st.tx.send(line);
    }
}

/// Instant (<1ms) global hotkey toggle (`Ctrl+Alt+P`):
/// If a session is already active, toggles Pause/Resume while preserving session, target app, device & models!
/// Only starts a brand new session when completely idle.
pub fn toggle_live_capture_quick(st: &DaemonState) -> bool {
    let mut cap = st.capture.lock();
    let has_streams = cap.loopback.is_some() || cap.mic.is_some() || {
        #[cfg(windows)]
        {
            cap.process_loopback.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    };
    if has_streams {
        let next_paused = !cap.paused;
        if let Some(ref lb) = cap.loopback {
            lb.set_paused(next_paused);
        }
        #[cfg(windows)]
        if let Some(ref pl) = cap.process_loopback {
            pl.set_paused(next_paused);
        }
        if let Some(ref mic) = cap.mic {
            mic.set_paused(next_paused);
        }
        cap.paused = next_paused;
        st.live_state_seq.fetch_add(1, Ordering::SeqCst);
        drop(cap);
        if next_paused {
            finalize_recent_partials(st);
            st.watchdog.heartbeat("audio_loopback", "paused");
        } else {
            st.watchdog.heartbeat("audio_loopback", "healthy");
        }
        return !next_paused;
    }

    let vad_mode = if cap.last_vad_mode == "fixed" {
        MaxSpeechMode::Fixed
    } else {
        MaxSpeechMode::Auto
    };
    let thresh = cap.last_energy_threshold.max(0.001);
    let mut started_any = false;

    if cap.last_include_loopback || !cap.last_include_mic {
        if let Ok(sess) = CaptureSession::start(
            cap.last_loopback_device.clone(),
            SpeakerChannel::Them,
            thresh,
            vad_mode,
            st.telemetry_tx.clone(),
            st.segment_tx.clone(),
        ) {
            cap.loopback = Some(sess);
            cap.capture_mode = "wasapi-loopback".into();
            started_any = true;
            st.watchdog.heartbeat("audio_loopback", "healthy");
        }
    }
    if cap.last_include_mic {
        if let Ok(sess) = CaptureSession::start(
            cap.last_mic_device.clone(),
            SpeakerChannel::You,
            thresh.min(0.0045),
            vad_mode,
            st.telemetry_tx.clone(),
            st.segment_tx.clone(),
        ) {
            cap.mic = Some(sess);
            if !started_any {
                cap.capture_mode = "mic-only".into();
            }
            started_any = true;
            st.watchdog.heartbeat("audio_mic", "healthy");
        }
    }
    if started_any {
        cap.paused = false;
        if cap.active_session_id.is_none() {
            if let Ok(sid) = st
                .store
                .lock()
                .new_session("Live Session", "live", unix_now())
            {
                cap.active_session_id = Some(sid);
            }
        }
        st.live_state_seq.fetch_add(1, Ordering::SeqCst);
        true
    } else {
        false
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

pub fn unavailable_route_key(provider_id: &str, model: &str) -> String {
    format!(
        "{}|{}",
        engine_providers::canonical_provider_alias(provider_id),
        model.trim()
    )
}

impl DaemonState {
    pub fn mark_route_unavailable(&self, provider_id: &str, model: &str, reason: String) {
        if model.trim().is_empty() {
            return;
        }
        let key = unavailable_route_key(provider_id, model);
        self.unavailable_routes.lock().insert(key, reason);
    }

    pub fn clear_route_unavailable(&self, provider_id: &str, model: &str) {
        let key = unavailable_route_key(provider_id, model);
        self.unavailable_routes.lock().remove(&key);
    }

    pub fn unavailable_routes_list(&self) -> Vec<Value> {
        let mut out: Vec<Value> = self
            .unavailable_routes
            .lock()
            .iter()
            .filter_map(|(k, reason)| {
                let (pid, mid) = k.split_once('|')?;
                Some(json!({
                    "provider_id": pid,
                    "model": mid,
                    "reason": reason,
                }))
            })
            .collect();
        out.sort_by(|a, b| {
            a["provider_id"]
                .as_str()
                .cmp(&b["provider_id"].as_str())
                .then_with(|| a["model"].as_str().cmp(&b["model"].as_str()))
        });
        out
    }

    /// Re-check saved primary & fallback routes against the current catalog snapshot.
    /// Flags non-local, non-custom models that are missing or marked `Deprecated`.
    pub fn validate_saved_routes_against_catalog(&self) {
        let routes: Vec<(String, String)> = {
            let cfg = self.pipeline_cfg.lock();
            let mut list = vec![(cfg.translation_provider_id.clone(), cfg.translation_model.clone())];
            for hop in &cfg.fallback_chain {
                list.push((hop.provider_id.clone(), hop.model.clone()));
            }
            list
        };
        for (pid, mid) in routes {
            let canon = engine_providers::canonical_provider_alias(&pid);
            if mid.trim().is_empty()
                || engine_providers::is_local_provider_id(&canon)
                || canon == "local-gguf"
                || self.vault_v2.get_custom_provider(&canon).is_some()
            {
                continue;
            }
            let Some(_prov) = self.catalog.get_provider(&canon) else {
                continue;
            };
            match self.catalog.get_model(&canon, &mid) {
                None => {
                    self.mark_route_unavailable(
                        &canon,
                        &mid,
                        "Model not found in current catalog (may have been removed)".into(),
                    );
                }
                Some(m) if m.status == engine_providers::ModelStatus::Deprecated => {
                    self.mark_route_unavailable(
                        &canon,
                        &mid,
                        "Model marked deprecated in catalog".into(),
                    );
                }
                Some(_) => {
                    // Preserve explicit runtime HTTP 404 reasons; only clear stale catalog flags.
                    let key = unavailable_route_key(&canon, &mid);
                    let mut map = self.unavailable_routes.lock();
                    if let Some(r) = map.get(&key) {
                        if r.contains("catalog") {
                            map.remove(&key);
                        }
                    }
                }
            }
        }
    }
}

pub fn spawn_catalog_auto_sync(state: Arc<DaemonState>) {
    tokio::spawn(async move {
        // Let startup UI settle first.
        tokio::time::sleep(Duration::from_secs(5)).await;
        let mut interval = tokio::time::interval(Duration::from_secs(6 * 3600));
        loop {
            interval.tick().await;
            if state.shutting_down.load(Ordering::Relaxed) {
                break;
            }
            if state.pipeline_cfg.lock().privacy_mode {
                continue;
            }
            let mut changed_any = false;
            if let Ok((changed, meta)) = state.catalog.refresh(&state.http, false).await {
                if changed {
                    changed_any = true;
                    state.log_event(
                        "info",
                        "catalog",
                        format!(
                            "Auto-synced models.dev catalog ({} providers, {} models)",
                            meta.provider_count, meta.model_count
                        ),
                        None,
                        None,
                    );
                }
            }
            let live = providers_api::sync_connected_providers_live(&state).await;
            if live.iter().any(|v| {
                v["added"].as_u64().unwrap_or(0) > 0 || v["deprecated"].as_u64().unwrap_or(0) > 0
            }) {
                changed_any = true;
            }
            state.validate_saved_routes_against_catalog();
            if changed_any {
                let meta = state.catalog.meta();
                state.emit_provider_event(
                    "catalog.refreshed",
                    json!({
                        "provider_count": meta.provider_count,
                        "model_count": meta.model_count,
                        "auto": true,
                    }),
                );
            }
        }
    });
}

pub async fn serve(addr: SocketAddr, state: Arc<DaemonState>) -> std::io::Result<()> {
    *state.port.lock() = addr.port();
    watchdog::install_panic_hook(&state);
    spawn_live_pipeline(state.clone());
    spawn_worker_watchdog(state.clone());
    spawn_catalog_auto_sync(state.clone());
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
        assert!(worker_target_blocked(
            "http://169.254.169.254/latest/meta-data"
        ));
        assert!(worker_target_blocked("http://metadata.google.internal/"));
        assert!(worker_target_blocked("file:///etc/passwd"));
        assert!(!worker_target_blocked("http://127.0.0.1:8890"));
        assert!(!worker_target_blocked("https://worker.example.com"));
    }

    #[test]
    fn daemon_token_is_stable_per_install() {
        let dir = std::env::temp_dir().join(format!("seavoice-token-test-{}", std::process::id()));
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
        let sid = store
            .new_session("Architecture Review", "meetings", 500.0)
            .unwrap();
        store
            .add_entry(
                sid,
                501.0,
                2.0,
                "you",
                "fa",
                "تست سیستم MCP",
                "Testing MCP server",
            )
            .unwrap();

        let list = handle_mcp_request(
            &store,
            &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}),
        );
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 10);
        for t in tools {
            assert_eq!(t["annotations"]["readOnlyHint"].as_bool(), Some(true));
            assert_eq!(t["annotations"]["destructiveHint"].as_bool(), Some(false));
            assert_eq!(t["annotations"]["idempotentHint"].as_bool(), Some(true));
            assert_eq!(t["annotations"]["openWorldHint"].as_bool(), Some(false));
        }

        let search = handle_mcp_request(
            &store,
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_transcripts","arguments":{"query":"MCP"}}}),
        );
        let body = search["result"]["content"][0]["text"].as_str().unwrap();
        assert!(body.contains("تست سیستم MCP"));

        let tr = handle_mcp_request(
            &store,
            &json!({"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"get_transcript","arguments":{"session_id":sid}}}),
        );
        let tr_body = tr["result"]["content"][0]["text"].as_str().unwrap();
        assert!(tr_body.contains("# Architecture Review"));
        assert!(tr_body.contains("تست سیستم MCP"));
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
        assert_eq!(
            parsed[0].display_name.as_deref(),
            Some("Qwen2.5 7B Instruct")
        );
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
        // Target zh: the mixed Persian/CJK/emoji payload exercises split UTF-8
        // without tripping the CJK-leak guard (which only applies to non-CJK targets).
        let (tr, _, _) = live_pro::translate_with_streaming_and_context(
            &st,
            1,
            "them",
            "Hello",
            "en",
            "zh",
            &[],
            "",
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
            &st,
            2,
            "them",
            "Loop test",
            "en",
            "fa",
            &[],
            "",
        )
        .await;
        assert!(loop_res.is_err());
        assert!(
            chunks_sent.load(Ordering::Relaxed) < 25,
            "outer SSE loop did not abort early"
        );

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn vault_key_never_leaks_to_override_base_url_and_export_keeps_full_session() {
        let dir =
            std::env::temp_dir().join(format!("seavoice_vault_export_{}", std::process::id()));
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
            skip_cache: None,
        };
        let err = execute_translation(&st, &req).await.unwrap_err();
        assert!(
            err.contains("Refusing to send stored vault API key"),
            "unexpected error: {err}"
        );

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
            "/api/pipeline/diagnostics",
            "/api/catalog/providers",
            "/api/catalog/models/search",
            "/api/local/providers",
            "/api/oauth/status/example",
            "/api/stream",
            "/api/providers/events",
            "/api/models/progress",
        ] {
            let r = client
                .get(format!("http://{local_addr}{path}"))
                .send()
                .await
                .unwrap();
            assert_eq!(
                r.status(),
                StatusCode::UNAUTHORIZED,
                "expected 401 on local {path}"
            );
        }
        for path in [
            "/api/stream",
            "/api/providers/events",
            "/api/models/progress",
        ] {
            assert_eq!(
                client
                    .get(format!(
                        "http://{local_addr}{path}?token={}",
                        local_tok.trim()
                    ))
                    .send()
                    .await
                    .unwrap()
                    .status(),
                StatusCode::OK,
                "authenticated EventSource route should accept the per-install query token: {path}"
            );
        }
        assert_eq!(
            client
                .get(format!("http://{local_addr}/api/state"))
                .send()
                .await
                .unwrap()
                .status(),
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
            client
                .get(format!("http://{lan_addr}/api/health"))
                .send()
                .await
                .unwrap()
                .status(),
            StatusCode::OK
        );
        assert_eq!(
            client
                .get(format!("http://{lan_addr}/api/state"))
                .send()
                .await
                .unwrap()
                .status(),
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
            "lmstudio",
            "qwen2.5-7b",
            "en",
            "fa",
            "anime",
            "casual",
            "Rust",
            &g,
            "Hello",
        );
        let k_model = live_pro::translation_cache_key(
            "lmstudio",
            "qwen3-14b",
            "en",
            "fa",
            "anime",
            "casual",
            "Rust",
            &g,
            "Hello",
        );
        let k_prompt = live_pro::translation_cache_key(
            "lmstudio",
            "qwen2.5-7b",
            "en",
            "fa",
            "anime",
            "formal",
            "Rust",
            &g,
            "Hello",
        );
        let k_vocab = live_pro::translation_cache_key(
            "lmstudio",
            "qwen2.5-7b",
            "en",
            "fa",
            "anime",
            "casual",
            "Go",
            &g,
            "Hello",
        );
        assert_ne!(k_base, k_model);
        assert_ne!(k_base, k_prompt);
        assert_ne!(k_base, k_vocab);

        assert_eq!(
            live_pro::clean_subtitle_translation(
                "Hello",
                "<think>hmm</think>Translation: \"سلام دنيا و كتاب\"",
                "fa"
            ),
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

        let fa_sys = live_pro::build_translation_system_prompt(
            "daily",
            "English",
            "Persian (Farsi)",
            None,
            None,
            &[],
        );
        assert!(fa_sys.contains("ZWNJ") && fa_sys.contains("ی, ک"));
        let zh_sys = live_pro::build_translation_system_prompt(
            "daily",
            "English",
            "Chinese",
            None,
            None,
            &[],
        );
        assert!(zh_sys.contains("CJK formatting"));
        let en_sys = live_pro::build_translation_system_prompt(
            "daily",
            "Persian (Farsi)",
            "English",
            None,
            None,
            &[],
        );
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
            &st,
            1,
            "them",
            "Hello world",
            "en",
            "fa",
            &[],
            "",
        )
        .await
        .unwrap();
        assert!(!cached1);
        assert_eq!(tr1, "سلام دنیا");
        assert_eq!(st.translate_cache_misses.load(Ordering::Relaxed), 1);

        let (tr2, _, cached2) = live_pro::translate_with_streaming_and_context(
            &st,
            2,
            "them",
            "Hello world",
            "en",
            "fa",
            &[],
            "",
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
            &st,
            3,
            "them",
            "Yes, I agree",
            "en",
            "fa",
            &ctx_turns,
            "",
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
            skip_cache: None,
        };
        let _ = execute_translation_with_context(&st, &tech_req, None, Some("technical"))
            .await
            .unwrap();
        let sys_after = captured_msgs.lock()[0]["content"]
            .as_str()
            .unwrap_or("")
            .to_string();
        assert!(
            sys_after.contains("technical meetings"),
            "expected technical system prompt, got: {sys_after}"
        );
        assert!(
            !sys_after.contains("StylePreset:"),
            "preset leaked into glossary: {sys_after}"
        );

        srv.abort();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn shutdown_all_cancels_downloads_and_is_idempotent() {
        let dir = std::env::temp_dir().join(format!(
            "seavoice_shutdown_{}_{}",
            std::process::id(),
            unix_now() as u64
        ));
        let st = DaemonState::new(Some(dir.join("seavoice.db")), false).unwrap();
        let cancel_flag = Arc::new(AtomicBool::new(false));
        st.download_cancels
            .lock()
            .insert("test-model".into(), cancel_flag.clone());
        let summary = st.shutdown_summary();
        assert_eq!(summary["active_downloads"].as_u64(), Some(1));
        assert_eq!(summary["listening"].as_bool(), Some(false));
        assert_eq!(summary["llama_server_running"].as_bool(), Some(false));

        st.shutdown_all();
        assert!(cancel_flag.load(Ordering::SeqCst));
        assert!(st.download_cancels.lock().is_empty());
        assert!(st.shutting_down.load(Ordering::SeqCst));

        // Second call must be a safe no-op.
        st.shutdown_all();
        assert!(st.shutting_down.load(Ordering::SeqCst));
        drop(st);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    #[ignore = "loads real local Hy-MT3-7B GGUF via bundled llama-server on GPU"]
    async fn live_local_gguf_hy_mt3_loads_on_vulkan_and_translates() {
        let local_app = std::env::var("LOCALAPPDATA").unwrap_or_default();
        let gguf = PathBuf::from(&local_app)
            .join("SeaVoice")
            .join("models")
            .join("gguf")
            .join("hy-mt3-7b")
            .join("Hy-MT3-7B-Q4_K_M.gguf");
        if !gguf.is_file() {
            eprintln!("Skipping: {} not found", gguf.display());
            return;
        }
        let dir = std::env::temp_dir().join(format!(
            "seavoice_live_gguf_e2e_{}_{}",
            std::process::id(),
            unix_now() as u64
        ));
        let st = DaemonState::new(Some(dir.join("e2e.db")), false).unwrap();
        let size = std::fs::metadata(&gguf).unwrap().len();
        st.models
            .record_installed(InstalledModelRecord {
                id: "hy-mt3-7b".into(),
                category: "translation".into(),
                runtime: "llama-server".into(),
                quant: "Q4_K_M".into(),
                file_path: gguf.to_string_lossy().into_owned(),
                sha256: "e08a5098918c6615e1a84fbe714637237bfdc832e17761bdde4bb65878eb17c9".into(),
                size_bytes: size,
            })
            .unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(st.clone());
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(75))
            .build()
            .unwrap();
        let tok = st.auth_token.clone();

        // 1) /api/local/providers must surface hy-mt3-7b under local-gguf even BEFORE starting llama-server!
        let provs: Value = client
            .get(format!("http://{addr}/api/local/providers"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        let lg = provs["providers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["id"] == "local-gguf")
            .expect("local-gguf missing");
        assert!(
            lg["models"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["id"] == "hy-mt3-7b"),
            "hy-mt3-7b not listed under local-gguf: {lg}"
        );

        // 2) Connect local-gguf -> auto-starts llama-server on discrete Vulkan GPU and waits for /health!
        let conn: Value = client
            .post(format!("http://{addr}/api/local/providers/connect"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .json(&json!({
                "provider_id": "local-gguf",
                "model": "hy-mt3-7b",
                "auto_load": true
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        eprintln!("CONNECT local-gguf => {conn}");
        assert_eq!(conn["ok"].as_bool(), Some(true), "connect failed: {conn}");
        assert_eq!(conn["loaded"].as_bool(), Some(true));

        // 3) /api/providers/test for local-gguf must pass!
        let test_res: Value = client
            .post(format!("http://{addr}/api/providers/test"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .json(&json!({
                "provider_id": "local-gguf",
                "model_id": "hy-mt3-7b",
                "model_type": "chat"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        eprintln!("TEST local-gguf => {test_res}");
        assert_eq!(test_res["ok"].as_bool(), Some(true), "provider test failed: {test_res}");

        // 4) /api/translate English -> Persian through Hy-MT3-7B!
        let tr: Value = client
            .post(format!("http://{addr}/api/translate"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .json(&json!({
                "provider_id": "local-gguf",
                "model": "hy-mt3-7b",
                "text": "Good morning everyone, welcome to the live meeting!",
                "source_lang": "en",
                "target_lang": "fa"
            }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        eprintln!("TRANSLATE Hy-MT3-7B => {tr}");
        assert_eq!(tr["ok"].as_bool(), Some(true), "translate failed: {tr}");
        let out_txt = tr["translation"].as_str().unwrap_or("");
        assert!(!out_txt.trim().is_empty(), "empty translation");

        // 5) Clean stop!
        let stop_res: Value = client
            .post(format!("http://{addr}/api/llm/stop"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(stop_res["stopped"].as_bool(), Some(true));

        srv.abort();
        st.shutdown_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn download_manager_endpoints_enforce_auth_ssrf_and_manage_local_ggufs() {
        let dir = std::env::temp_dir().join(format!(
            "seavoice_dl_mgr_{}_{}",
            std::process::id(),
            unix_now() as u64
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let st = DaemonState::new(Some(dir.join("mgr.db")), false).unwrap();

        // Create a valid fake GGUF file + an orphaned .part file inside temp dir.
        let fake_gguf = dir.join("my-custom-q4_k_m.gguf");
        std::fs::write(&fake_gguf, b"GGUF\x03\x00\x00\x00dummy-payload").unwrap();
        let bad_file = dir.join("not-gguf.gguf");
        std::fs::write(&bad_file, b"<html>404</html>").unwrap();
        let part_dir = st.models.root().join("gguf").join("orphan");
        std::fs::create_dir_all(&part_dir).unwrap();
        std::fs::write(part_dir.join("broken.part"), b"partial-bytes-12345").unwrap();

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = build_router(st.clone());
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let client = reqwest::Client::builder().no_proxy().build().unwrap();
        let tok = st.auth_token.clone();

        // 1) /api/models/manager requires daemon token!
        let unauth = client
            .get(format!("http://{addr}/api/models/manager"))
            .send()
            .await
            .unwrap();
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // 2) SSRF & loopback URLs must be rejected on /api/models/download-url!
        for evil in [
            "http://169.254.169.254/latest/meta-data/model.gguf",
            "http://127.0.0.1:8787/model.gguf",
            "file:///C:/Windows/win.ini",
        ] {
            let r = client
                .post(format!("http://{addr}/api/models/download-url"))
                .header(DAEMON_TOKEN_HEADER, &tok)
                .json(&json!({ "url": evil }))
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "must reject {evil}");
        }

        // 3) Import non-GGUF must be rejected; valid GGUF must register cleanly!
        let bad_imp = client
            .post(format!("http://{addr}/api/models/import-llm"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .json(&json!({ "path": bad_file.to_string_lossy() }))
            .send()
            .await
            .unwrap();
        assert_eq!(bad_imp.status(), StatusCode::BAD_REQUEST);

        let good_imp: Value = client
            .post(format!("http://{addr}/api/models/import-llm"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .json(&json!({ "path": fake_gguf.to_string_lossy() }))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(good_imp["ok"].as_bool(), Some(true));
        let imported_id = good_imp["model"]["id"].as_str().unwrap().to_string();
        assert_eq!(good_imp["model"]["quant"].as_str(), Some("Q4_K_M"));

        // 4) /api/models/manager lists the imported custom GGUF + built-in catalog models!
        let mgr: Value = client
            .get(format!("http://{addr}/api/models/manager"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(mgr["ok"].as_bool(), Some(true));
        let items = mgr["items"].as_array().unwrap();
        assert!(items.iter().any(|x| x["id"] == imported_id && x["status"] == "installed"));
        assert!(items.iter().any(|x| x["id"] == "hy-mt3-7b"));
        assert!(items.iter().any(|x| x["category"] == "asr"));

        // 5) Clean partials frees our orphan .part file!
        let cleaned: Value = client
            .post(format!("http://{addr}/api/models/clean-partials"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .json(&json!({}))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(cleaned["ok"].as_bool(), Some(true));
        assert_eq!(cleaned["removed"].as_u64(), Some(1));
        assert!(cleaned["freed_bytes"].as_u64().unwrap() > 0);

        // 6) Delete imported local GGUF cleanly removes file & manifest record!
        let del: Value = client
            .delete(format!("http://{addr}/api/models/local/{imported_id}"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(del["ok"].as_bool(), Some(true));
        assert!(!fake_gguf.exists());

        srv.abort();
        st.shutdown_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn room_translate_after_session_stop_never_self_deadlocks() {
        let dir = std::env::temp_dir().join(format!(
            "seavoice_room_deadlock_{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let st = DaemonState::new(Some(dir.join("room.db")), false).unwrap();
        let tok = st.auth_token.clone();
        let room_tok = st.room_token.clone();
        let app = build_router(st.clone());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        // Populate a session with a persisted entry, then clear recent & active_session_id (mimicking post-stop + >200 lines)
        {
            let sid = st.store.lock().new_session("Test", "live", 1.0).unwrap();
            let _ = st.store.lock().add_entry(sid, 1.0, 1.0, "them", "en", "Hello world", "سلام");
            st.capture.lock().active_session_id = None;
            st.recent.lock().clear();
        }

        // Lookup a missing line id when active_session_id == None (used to self-deadlock on st.recent.lock())
        let resp = client
            .get(format!("http://{addr}/api/room/translate?id=999999&lang=fa&token={room_tok}"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .send()
            .await
            .expect("must return promptly without self-deadlock");
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        // Daemon must still answer /api/state immediately (st.recent not wedged)
        let state_resp = client
            .get(format!("http://{addr}/api/state"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .send()
            .await
            .expect("api_state must respond after room_translate");
        assert_eq!(state_resp.status(), StatusCode::OK);

        srv.abort();
        st.shutdown_all();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
