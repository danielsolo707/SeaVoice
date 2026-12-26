//! Crash, Panic, Hang & Stall Watchdog for SeaVoice Daemon.
//! - Unclean-shutdown sentinel (`running.lock`) detects crashes from the previous run.
//! - Global panic hook writes sanitized JSON crash reports (`crash-reports/panic-*.json`) without deadlocking.
//! - Per-component heartbeats & stall detection (`pipeline`, `audio_loopback`, `audio_mic`, `asr`, `translator`).
//! - Circuit breaker prevents tight crash/restart loops under persistent faults.
//! - Soft & hard recovery APIs (`GET /api/system/watchdog`, `POST /api/system/recover`).

use super::*;
use std::collections::BTreeMap;
use std::panic::PanicHookInfo;
use std::path::Path;
use std::sync::{OnceLock, Weak};

pub const ASR_STALL_TIMEOUT_MS: u64 = 30_000;
pub const PIPELINE_HEARTBEAT_STALE_MS: u64 = 45_000;
const MAX_CRASH_REPORTS: usize = 20;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComponentHealth {
    pub name: String,
    pub state: String, // "healthy" | "idle" | "paused" | "degraded" | "stalled" | "recovering" | "crashed"
    pub last_beat_ms: u64,
    pub age_ms: u64,
    pub panic_count: u64,
    pub stall_count: u64,
    pub recovery_count: u64,
    pub last_error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrashReport {
    pub seq: u64,
    pub ts_ms: u64,
    pub thread: String,
    pub location: String,
    pub message: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SentinelInfo {
    pub pid: u32,
    pub started_ms: u64,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum BreakerState {
    Closed,
    Open,
    HalfOpen,
}

#[derive(Debug)]
pub struct CircuitBreaker {
    threshold: u32,
    cooldown: Duration,
    consecutive_failures: u32,
    opened_at: Option<Instant>,
    state: BreakerState,
}

impl CircuitBreaker {
    pub fn new(threshold: u32, cooldown: Duration) -> Self {
        Self {
            threshold: threshold.max(1),
            cooldown,
            consecutive_failures: 0,
            opened_at: None,
            state: BreakerState::Closed,
        }
    }

    pub fn allow(&mut self) -> bool {
        match self.state {
            BreakerState::Closed | BreakerState::HalfOpen => true,
            BreakerState::Open => {
                if let Some(at) = self.opened_at {
                    if at.elapsed() >= self.cooldown {
                        self.state = BreakerState::HalfOpen;
                        return true;
                    }
                }
                false
            }
        }
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.opened_at = None;
        self.state = BreakerState::Closed;
    }

    pub fn record_failure(&mut self) -> BreakerState {
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        if self.state == BreakerState::HalfOpen || self.consecutive_failures >= self.threshold {
            self.state = BreakerState::Open;
            self.opened_at = Some(Instant::now());
        }
        self.state
    }

    pub fn reset(&mut self) {
        self.record_success();
    }

    pub fn state(&self) -> BreakerState {
        self.state
    }

    pub fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }
}

struct ComponentEntry {
    state: String,
    last_beat_ms: u64,
    panic_count: u64,
    stall_count: u64,
    recovery_count: u64,
    last_error: Option<String>,
}

impl Default for ComponentEntry {
    fn default() -> Self {
        Self {
            state: "idle".into(),
            last_beat_ms: now_ms(),
            panic_count: 0,
            stall_count: 0,
            recovery_count: 0,
            last_error: None,
        }
    }
}

pub struct WatchdogState {
    components: Mutex<BTreeMap<String, ComponentEntry>>,
    pub pipeline_breaker: Mutex<CircuitBreaker>,
    pub asr_breaker: Mutex<CircuitBreaker>,
    pub panic_count: AtomicU64,
    pub stall_count: AtomicU64,
    pub recovery_count: AtomicU64,
    pub asr_infer_started_ms: AtomicU64,
    pub unclean_exit_detected: AtomicBool,
    pub previous_run: Mutex<Option<SentinelInfo>>,
    pub recent_crashes: Mutex<VecDeque<CrashReport>>,
    crash_seq: AtomicU64,
    data_dir: PathBuf,
}

impl WatchdogState {
    pub fn new(data_dir: PathBuf) -> Self {
        let mut map = BTreeMap::new();
        for name in [
            "pipeline",
            "audio_loopback",
            "audio_mic",
            "asr",
            "translator",
            "lmstudio",
        ] {
            map.insert(name.to_string(), ComponentEntry::default());
        }

        let sentinel_path = data_dir.join("running.lock");
        let mut unclean = false;
        let mut prev_run = None;
        if sentinel_path.is_file() {
            if let Ok(raw) = std::fs::read_to_string(&sentinel_path) {
                if let Ok(info) = serde_json::from_str::<SentinelInfo>(&raw) {
                    // Only flag if it's from a different PID (avoids false positives in parallel unit tests sharing a temp path).
                    if info.pid != std::process::id() {
                        unclean = true;
                        prev_run = Some(info);
                    }
                }
            }
        }
        let _ = std::fs::create_dir_all(&data_dir);
        let cur_info = SentinelInfo {
            pid: std::process::id(),
            started_ms: now_ms(),
            version: env!("CARGO_PKG_VERSION").to_string(),
        };
        if let Ok(txt) = serde_json::to_string(&cur_info) {
            let _ = std::fs::write(&sentinel_path, txt);
        }

        let recent_crashes = load_recent_crash_reports(&data_dir);

        Self {
            components: Mutex::new(map),
            pipeline_breaker: Mutex::new(CircuitBreaker::new(5, Duration::from_secs(10))),
            asr_breaker: Mutex::new(CircuitBreaker::new(4, Duration::from_secs(15))),
            panic_count: AtomicU64::new(0),
            stall_count: AtomicU64::new(0),
            recovery_count: AtomicU64::new(0),
            asr_infer_started_ms: AtomicU64::new(0),
            unclean_exit_detected: AtomicBool::new(unclean),
            previous_run: Mutex::new(prev_run),
            recent_crashes: Mutex::new(recent_crashes),
            crash_seq: AtomicU64::new(1),
            data_dir,
        }
    }

    pub fn clear_sentinel(&self) {
        let _ = std::fs::remove_file(self.data_dir.join("running.lock"));
    }

    pub fn heartbeat(&self, component: &str, state: &str) {
        let mut g = self.components.lock();
        let entry = g.entry(component.to_string()).or_default();
        entry.last_beat_ms = now_ms();
        entry.state = state.to_string();
        if state == "healthy" || state == "idle" {
            entry.last_error = None;
        }
    }

    pub fn mark_error(&self, component: &str, state: &str, err: impl Into<String>) {
        let mut g = self.components.lock();
        let entry = g.entry(component.to_string()).or_default();
        entry.last_beat_ms = now_ms();
        entry.state = state.to_string();
        entry.last_error = Some(redact_secrets(&err.into()));
    }

    pub fn record_panic(&self, component: &str, message: impl Into<String>) {
        self.panic_count.fetch_add(1, Ordering::Relaxed);
        let msg = redact_secrets(&message.into());
        if let Some(mut g) = self.components.try_lock() {
            let entry = g.entry(component.to_string()).or_default();
            entry.panic_count += 1;
            entry.state = "crashed".into();
            entry.last_beat_ms = now_ms();
            entry.last_error = Some(msg);
        }
    }

    pub fn record_stall(&self, component: &str, reason: impl Into<String>) {
        self.stall_count.fetch_add(1, Ordering::Relaxed);
        let msg = redact_secrets(&reason.into());
        let mut g = self.components.lock();
        let entry = g.entry(component.to_string()).or_default();
        entry.stall_count += 1;
        entry.state = "stalled".into();
        entry.last_beat_ms = now_ms();
        entry.last_error = Some(msg);
    }

    pub fn record_recovery(&self, component: &str) {
        self.recovery_count.fetch_add(1, Ordering::Relaxed);
        let mut g = self.components.lock();
        let entry = g.entry(component.to_string()).or_default();
        entry.recovery_count += 1;
        entry.state = "recovering".into();
        entry.last_beat_ms = now_ms();
    }

    pub fn record_asr_infer_start(&self) {
        self.asr_infer_started_ms.store(now_ms(), Ordering::Release);
        self.heartbeat("asr", "healthy");
    }

    pub fn record_asr_infer_end(&self) {
        self.asr_infer_started_ms.store(0, Ordering::Release);
        self.heartbeat("asr", "healthy");
    }

    pub fn write_crash_report(
        &self,
        thread: String,
        location: String,
        raw_message: String,
    ) -> CrashReport {
        let seq = self.crash_seq.fetch_add(1, Ordering::Relaxed);
        let ts_ms = now_ms();
        let report = CrashReport {
            seq,
            ts_ms,
            thread,
            location,
            message: redact_secrets(&raw_message),
            version: env!("CARGO_PKG_VERSION").to_string(),
        };
        let dir = self.data_dir.join("crash-reports");
        if std::fs::create_dir_all(&dir).is_ok() {
            let file = dir.join(format!("panic-{ts_ms}-{seq}.json"));
            if let Ok(json_txt) = serde_json::to_string_pretty(&report) {
                let _ = std::fs::write(&file, json_txt);
            }
            prune_old_crash_reports(&dir);
        }
        if let Some(mut q) = self.recent_crashes.try_lock() {
            q.push_front(report.clone());
            while q.len() > MAX_CRASH_REPORTS {
                q.pop_back();
            }
        }
        report
    }

    /// Evaluate all component timers for hangs/stalls and trigger safe automatic remediation.
    pub fn check_stalls(&self, st: &DaemonState, asr_stall_timeout_ms: u64) -> Vec<String> {
        let mut actions = Vec::new();
        let now = now_ms();

        // 1. Stuck ASR inference check -> cooperative cancel via CancelToken!
        let infer_start = self.asr_infer_started_ms.load(Ordering::Acquire);
        if infer_start > 0 && now.saturating_sub(infer_start) >= asr_stall_timeout_ms {
            let elapsed = now.saturating_sub(infer_start);
            self.record_stall("asr", format!("ASR inference stalled for {elapsed}ms"));
            if st.transcribe.cancel_active() {
                self.record_recovery("asr");
                actions.push(format!("cancelled stalled ASR inference ({elapsed}ms)"));
                st.log_event(
                    "warn",
                    "watchdog",
                    format!("Cancelled stalled ASR inference after {}s", elapsed / 1000),
                    None,
                    Some(
                        "Consider switching to a smaller/faster speech model if stalls repeat."
                            .into(),
                    ),
                );
            }
            self.asr_infer_started_ms.store(0, Ordering::Release);
        }

        // 2. Dead audio capture thread check (only when session is active and not paused!)
        let (dead_loopback, dead_mic) = {
            let cap = st.capture.lock();
            if cap.paused {
                (false, false)
            } else {
                let dl = cap
                    .loopback
                    .as_ref()
                    .map(|s| !s.is_alive())
                    .unwrap_or(false)
                    || {
                        #[cfg(windows)]
                        {
                            cap.process_loopback
                                .as_ref()
                                .map(|s| !s.is_alive())
                                .unwrap_or(false)
                        }
                        #[cfg(not(windows))]
                        {
                            false
                        }
                    };
                let dm = cap.mic.as_ref().map(|s| !s.is_alive()).unwrap_or(false);
                (dl, dm)
            }
        };
        if dead_loopback {
            self.record_stall(
                "audio_loopback",
                "Loopback audio capture thread exited unexpectedly",
            );
            actions.push("audio_loopback thread exited unexpectedly".into());
            st.log_event(
                "error",
                "watchdog",
                "Audio loopback thread stopped unexpectedly",
                None,
                Some("Click Recover or Pause/Resume to re-open the audio device.".into()),
            );
        }
        if dead_mic {
            self.record_stall("audio_mic", "Microphone capture thread exited unexpectedly");
            actions.push("audio_mic thread exited unexpectedly".into());
        }

        actions
    }

    pub fn snapshot(&self, st: &DaemonState) -> Value {
        let now = now_ms();
        let components: Vec<ComponentHealth> = self
            .components
            .lock()
            .iter()
            .map(|(name, e)| ComponentHealth {
                name: name.clone(),
                state: e.state.clone(),
                last_beat_ms: e.last_beat_ms,
                age_ms: now.saturating_sub(e.last_beat_ms),
                panic_count: e.panic_count,
                stall_count: e.stall_count,
                recovery_count: e.recovery_count,
                last_error: e.last_error.clone(),
            })
            .collect();
        let overall_ok = components
            .iter()
            .all(|c| !matches!(c.state.as_str(), "crashed" | "stalled"));
        let eng = st.transcribe.status();
        let pipe_brk = format!("{:?}", self.pipeline_breaker.lock().state());
        let asr_brk = format!("{:?}", self.asr_breaker.lock().state());
        let asr_started = self.asr_infer_started_ms.load(Ordering::Acquire);
        let asr_infer_age_ms = if asr_started > 0 {
            now.saturating_sub(asr_started)
        } else {
            0
        };
        json!({
            "ok": true,
            "healthy": overall_ok,
            "panic_count": self.panic_count.load(Ordering::Relaxed),
            "stall_count": self.stall_count.load(Ordering::Relaxed),
            "recovery_count": self.recovery_count.load(Ordering::Relaxed),
            "unclean_exit_detected": self.unclean_exit_detected.load(Ordering::Relaxed),
            "previous_run": self.previous_run.lock().clone(),
            "asr_inferring": eng.inferring,
            "asr_infer_age_ms": asr_infer_age_ms,
            "breakers": {
                "pipeline": pipe_brk,
                "asr": asr_brk,
            },
            "components": components,
            "recent_crashes": self.recent_crashes.lock().iter().take(10).cloned().collect::<Vec<_>>(),
        })
    }
}

fn load_recent_crash_reports(data_dir: &Path) -> VecDeque<CrashReport> {
    let dir = data_dir.join("crash-reports");
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(&dir) {
        for ent in entries.flatten() {
            let p = ent.path();
            if p.extension().and_then(|e| e.to_str()) != Some("json") {
                continue;
            }
            if let Ok(raw) = std::fs::read_to_string(&p) {
                if let Ok(rep) = serde_json::from_str::<CrashReport>(&raw) {
                    out.push(rep);
                }
            }
        }
    }
    out.sort_by(|a, b| b.ts_ms.cmp(&a.ts_ms));
    out.truncate(MAX_CRASH_REPORTS);
    out.into()
}

fn prune_old_crash_reports(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("json"))
        .collect();
    if files.len() <= MAX_CRASH_REPORTS {
        return;
    }
    files.sort();
    let remove_count = files.len() - MAX_CRASH_REPORTS;
    for path in files.into_iter().take(remove_count) {
        let _ = std::fs::remove_file(path);
    }
}

static HOOK_STATE: OnceLock<Mutex<Weak<DaemonState>>> = OnceLock::new();
static HOOK_INSTALLED: OnceLock<()> = OnceLock::new();

pub fn format_panic_info(info: &PanicHookInfo<'_>) -> (String, String) {
    let loc = info
        .location()
        .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
        .unwrap_or_else(|| "unknown".into());
    let msg = if let Some(s) = info.payload().downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = info.payload().downcast_ref::<String>() {
        s.clone()
    } else {
        "panic (non-string payload)".into()
    };
    (loc, msg)
}

/// Install a process-wide panic hook once that logs sanitized crash reports without deadlocking.
pub fn install_panic_hook(state: &Arc<DaemonState>) {
    let slot = HOOK_STATE.get_or_init(|| Mutex::new(Weak::new()));
    *slot.lock() = Arc::downgrade(state);

    HOOK_INSTALLED.get_or_init(|| {
        let prev = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let (loc, msg) = format_panic_info(info);
            let thread = std::thread::current()
                .name()
                .unwrap_or("unnamed")
                .to_string();
            if let Some(weak_slot) = HOOK_STATE.get() {
                if let Some(g) = weak_slot.try_lock() {
                    if let Some(st) = g.upgrade() {
                        st.watchdog.record_panic("runtime", format!("{msg} @ {loc}"));
                        st.watchdog.write_crash_report(thread, loc.clone(), msg.clone());
                        if let Some(mut log) = st.diagnostics_log.try_lock() {
                            if log.len() >= 80 {
                                log.pop_front();
                            }
                            log.push_back(DiagnosticEvent {
                                id: st.diag_seq.fetch_add(1, Ordering::Relaxed),
                                ts: unix_now(),
                                level: "error".into(),
                                source: "panic".into(),
                                message: format!("Recovered panic: {}", redact_secrets(&msg)),
                                detail: Some(loc),
                                fix_hint: Some("Check System → Diagnostics or press Recover if audio/ASR stopped.".into()),
                            });
                        }
                    }
                }
            }
            prev(info);
        }));
    });
}

/// Execute soft or hard runtime recovery without closing the user's app.
pub async fn perform_recovery(st: &Arc<DaemonState>, hard: bool) -> Value {
    let mut actions = Vec::new();

    // 1. Cancel any stuck ASR run immediately.
    if st.transcribe.cancel_active() {
        actions.push("cancelled_active_asr".to_string());
    }
    st.watchdog.asr_infer_started_ms.store(0, Ordering::Release);

    // 2. Reset circuit breakers and clear sticky pipeline error.
    st.watchdog.pipeline_breaker.lock().reset();
    st.watchdog.asr_breaker.lock().reset();
    *st.last_pipeline_error.lock() = None;
    st.watchdog.record_recovery("pipeline");
    st.watchdog.record_recovery("asr");
    actions.push("reset_breakers_and_errors".into());

    // 3. Finalize any dangling partial cues.
    finalize_recent_partials(st);
    actions.push("finalized_partials".into());

    // 4. Hard recovery: flush caches and reload active ASR model cleanly.
    let mut reloaded_model = None;
    if hard {
        st.translation_cache.lock().clear();
        actions.push("cleared_translation_cache".into());
        let eng = st.transcribe.clone();
        let ddir = st.data_dir.clone();
        let fallback_id = st.pipeline_cfg.lock().asr_model.clone();
        let pref = engine_transcribe::BackendPreference::from_mode_str(
            &st.pipeline_cfg.lock().compute_device_mode,
        );
        let res = tokio::task::spawn_blocking(move || {
            let prev = eng.unload_sync();
            let target = prev.or_else(|| (!fallback_id.is_empty()).then_some(fallback_id));
            target.map(|id| eng.load_model_with_preference(&ddir, &id, pref, false))
        })
        .await;
        if let Ok(Some(Ok(status))) = res {
            reloaded_model = status.model_id;
            actions.push("reloaded_asr_model".into());
        }
    }

    // 5. Restart dead loopback/process-loopback/mic stream if a session is currently active and not paused.
    let need_reopen = {
        let cap = st.capture.lock();
        let has_session = cap.active_session_id.is_some();
        let dead_lb = cap
            .loopback
            .as_ref()
            .map(|s| !s.is_alive())
            .unwrap_or(false)
            || {
                #[cfg(windows)]
                {
                    cap.process_loopback
                        .as_ref()
                        .map(|s| !s.is_alive())
                        .unwrap_or(false)
                }
                #[cfg(not(windows))]
                {
                    false
                }
            };
        let dead_mic = cap.mic.as_ref().map(|s| !s.is_alive()).unwrap_or(false);
        has_session && !cap.paused && (dead_lb || dead_mic)
    };
    if need_reopen {
        let resumed = handlers_core::reopen_capture_from_saved(st).await;
        if resumed {
            st.watchdog.heartbeat("audio_loopback", "healthy");
            actions.push("reopened_audio_loopback".into());
        }
    }

    st.watchdog
        .unclean_exit_detected
        .store(false, Ordering::Relaxed);
    st.watchdog.heartbeat("pipeline", "healthy");
    st.watchdog.heartbeat("asr", "healthy");
    st.log_event(
        "info",
        "watchdog",
        format!(
            "Completed {} recovery ({})",
            if hard { "hard" } else { "soft" },
            actions.join(", ")
        ),
        None,
        None,
    );
    json!({
        "ok": true,
        "hard": hard,
        "actions": actions,
        "reloaded_model": reloaded_model,
        "watchdog": st.watchdog.snapshot(st),
    })
}

pub(crate) async fn api_system_watchdog(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(st.watchdog.snapshot(&st)).into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct RecoverReq {
    #[serde(default)]
    pub(crate) hard: bool,
}

pub(crate) async fn api_system_recover(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<RecoverReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let hard = body.map(|b| b.0.hard).unwrap_or(false);
    Json(perform_recovery(&st, hard).await).into_response()
}
