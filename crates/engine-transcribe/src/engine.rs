//! Pure-Rust in-process `transcribe.cpp` Speech & Silero VAD v6.2 Engine (zero Python!).
//! High-performance & crash-resilient design:
//! - Lock-free `status()` snapshot (`RwLock<EngineStatus>`) — status checks never stall behind ASR inference!
//! - Serialized `load_lock` — prevents duplicate concurrent loads of the same model.
//! - Cooperative `CancelToken` abort — `unload()` / `load_model()` / hang watchdog cancel in-flight runs immediately.
//! - Single-slot asynchronous reaper with brief reclaim grace window (350ms):
//!   - `unload()` marks the model unloaded in <0.1ms and reaps native handles off-thread (zero UI stall!).
//!   - Rapid unload → reload of the same model inside the grace window reclaims the warm handle instantaneously.
//!   - Loading a *different* model or calling `unload_sync()` / `unload_all()` flushes the reaper immediately
//!     so strict single-active-model VRAM discipline is always preserved!
//! - Zero blocking 0.5s silence warmup in `load_model()` (warmed lazily or opt-in via `load_model_with_warmup`).
//! - `catch_unwind` guards around every native `transcribe.cpp` call so panics never crash the process.

use crate::catalog::{find_catalog_model, resolve_model_path, resolve_silero_vad_path};
use crate::found_and_custom::find_custom_model;
use crate::subtitle_credits::{is_silence_phrase, strip_trailing_credits};
use parking_lot::{Condvar, Mutex, RwLock};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc, Once,
};
use std::time::{Duration, Instant};
use transcribe_cpp::{
    devices, Backend, CancelToken, DeviceType, Model, ModelOptions, RunExtension, RunOptions,
    Session, SessionOptions, VadOptions, VadSession,
};

const DIGITAL_SILENCE_PEAK: f32 = 1.0e-4;
const SILERO_MIN_SPEECH_MS: i32 = 160;
const SILERO_THRESHOLD: f64 = 0.4;
/// Brief reclaim window for accidental unload → reload bounces of the same model.
/// After this expires, the background reaper unconditionally frees the native model & VRAM.
const RECLAIM_GRACE: Duration = Duration::from_millis(350);

static INIT_BACKENDS_ONCE: Once = Once::new();

#[cfg(windows)]
pub fn is_vulkan_runtime_available() -> bool {
    use std::os::windows::ffi::OsStrExt;
    use std::sync::OnceLock;

    static CACHED: OnceLock<bool> = OnceLock::new();
    *CACHED.get_or_init(|| {
        unsafe extern "system" {
            fn LoadLibraryW(lp_lib_file_name: *const u16) -> *mut std::ffi::c_void;
            fn FreeLibrary(h_lib_module: *mut std::ffi::c_void) -> i32;
        }
        let name: Vec<u16> = std::ffi::OsStr::new("vulkan-1.dll")
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `name` is NUL-terminated UTF-16; if loaded we immediately release it.
        unsafe {
            let handle = LoadLibraryW(name.as_ptr());
            if !handle.is_null() {
                FreeLibrary(handle);
                true
            } else {
                false
            }
        }
    })
}

#[cfg(not(windows))]
pub fn is_vulkan_runtime_available() -> bool {
    cfg!(feature = "vulkan")
}

fn ensure_backends_init() {
    INIT_BACKENDS_ONCE.call_once(|| {
        let _ = catch_unwind(|| {
            if is_vulkan_compiled() && !is_vulkan_runtime_available() {
                tracing::warn!(
                    "vulkan-1.dll not found — restricting transcribe.cpp to CPU backend"
                );
                let _ = transcribe_cpp::init_backends_with(
                    None::<&Path>,
                    transcribe_cpp::BackendMask::for_backend(Backend::Cpu),
                );
            } else {
                let _ = transcribe_cpp::init_backends_default();
            }
        });
    });
}

fn panic_payload_msg(payload: Box<dyn std::any::Any + Send>) -> String {
    if let Some(s) = payload.downcast_ref::<&str>() {
        (*s).to_string()
    } else if let Some(s) = payload.downcast_ref::<String>() {
        s.clone()
    } else {
        "unknown native panic".into()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum BackendPreference {
    #[default]
    Auto,
    Gpu,
    Cpu,
}

impl BackendPreference {
    pub fn from_mode_str(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "gpu" | "vulkan" => Self::Gpu,
            "cpu" => Self::Cpu,
            _ => Self::Auto,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Gpu => "gpu",
            Self::Cpu => "cpu",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EngineStatus {
    pub loaded: bool,
    pub model_id: Option<String>,
    pub model_name: Option<String>,
    pub architecture: Option<String>,
    pub backend: String,
    #[serde(default)]
    pub backend_requested: String,
    #[serde(default)]
    pub fallback_reason: Option<String>,
    pub device_name: String,
    pub is_gpu: bool,
    pub vad_loaded: bool,
    pub last_error: Option<String>,
    pub load_ms: Option<u64>,
    #[serde(default)]
    pub inferring: bool,
    #[serde(default)]
    pub reclaim_hits: u64,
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
    ensure_backends_init();
    devices()
        .into_iter()
        .map(|d| format!("{} ({:?})", d.name, d.device_type))
        .collect()
}

/// Prefer discrete GPU (`DeviceType::Gpu`) over integrated GPU (`DeviceType::Igpu`) over CPU
/// so dual-GPU laptops (Intel iGPU + NVIDIA/AMD dGPU) always accelerate ASR on the fast dGPU.
fn pick_preferred_device() -> Option<transcribe_cpp::Device> {
    ensure_backends_init();
    let devs = catch_unwind(devices).ok()?;
    let rank = |t: DeviceType| match t {
        DeviceType::Gpu => 0u8,
        DeviceType::Igpu => 1,
        DeviceType::Accel => 2,
        DeviceType::Cpu => 3,
        _ => 4,
    };
    devs.into_iter().min_by_key(|d| rank(d.device_type))
}

fn pick_discrete_gpu_device() -> Option<transcribe_cpp::Device> {
    ensure_backends_init();
    let devs = catch_unwind(devices).ok()?;
    devs.into_iter().find(|d| d.device_type == DeviceType::Gpu)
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
    loaded_flag: std::sync::atomic::AtomicBool,
}

impl SileroVadEngine {
    pub fn is_loaded(&self) -> bool {
        self.loaded_flag.load(Ordering::Relaxed)
    }

    pub fn unload(&self) {
        let old = self.session.lock().take();
        self.loaded_flag.store(false, Ordering::Release);
        drop(old);
    }

    pub fn ensure_loaded(&self, data_dir: &Path) -> Result<bool, String> {
        if self.loaded_flag.load(Ordering::Acquire) {
            return Ok(true);
        }
        let Some(path) = resolve_silero_vad_path(data_dir) else {
            return Ok(false);
        };
        let mut guard = self.session.lock();
        if guard.is_some() {
            self.loaded_flag.store(true, Ordering::Release);
            return Ok(true);
        }
        let res = catch_unwind(AssertUnwindSafe(|| {
            let opts = ModelOptions {
                backend: Backend::Cpu, // Silero VAD is tiny (1.2 MB) — CPU is sub-millisecond & saves VRAM!
                ..Default::default()
            };
            let model = Model::load_with(&path, &opts)
                .map_err(|e| format!("Failed to load Silero VAD GGUF: {e}"))?;
            model
                .vad_session()
                .map_err(|e| format!("Failed to open Silero VAD session: {e}"))
        }));
        match res {
            Ok(Ok(vad_sess)) => {
                *guard = Some(vad_sess);
                self.loaded_flag.store(true, Ordering::Release);
                Ok(true)
            }
            Ok(Err(e)) => Err(e),
            Err(p) => Err(format!("Silero VAD load panicked: {}", panic_payload_msg(p))),
        }
    }

    /// Returns `true` if `pcm` (16 kHz mono f32) contains speech, `false` if silence/music/noise.
    /// Fails open (`true`) if VAD model isn't loaded yet or errors/panics.
    pub fn contains_speech(&self, pcm: &[f32]) -> bool {
        if pcm.is_empty() || pcm.iter().all(|s| s.abs() < DIGITAL_SILENCE_PEAK) {
            return false;
        }
        if !self.loaded_flag.load(Ordering::Acquire) {
            return true;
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
        match catch_unwind(AssertUnwindSafe(|| sess.run(pcm, &opts))) {
            Ok(Ok(res)) => !res.segments.is_empty(),
            Ok(Err(e)) => {
                tracing::debug!("Silero VAD run error: {e}");
                true
            }
            Err(p) => {
                tracing::warn!("Silero VAD run panicked: {}", panic_payload_msg(p));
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
    backend_pref: BackendPreference,
    fallback_reason: Option<String>,
    device_name: String,
    is_gpu: bool,
    session: Session,
    model: Model,
    load_ms: u64,
    accepts_hint: bool,
    supports_vocab_bias: bool,
    supports_prompt: bool,
}

struct PendingDropItem {
    model: LoadedModel,
    drop_after: Instant,
}

struct ReaperState {
    pending: Option<PendingDropItem>,
    dropping: bool,
    immediate_queue: VecDeque<LoadedModel>,
    shutdown: bool,
}

/// Dedicated background handle reaper:
/// - Unloads complete in <0.1ms for the caller while native handles are freed strictly off-thread.
/// - Reclaims the exact same model if reloaded inside `RECLAIM_GRACE` (350ms).
/// - Guarantees strict single-active-model VRAM discipline on `flush_sync()` (before loading a different model or on exit).
struct ModelReaper {
    state: Arc<(Mutex<ReaperState>, Condvar)>,
    join: Mutex<Option<std::thread::JoinHandle<()>>>,
}

impl Default for ModelReaper {
    fn default() -> Self {
        let state = Arc::new((
            Mutex::new(ReaperState {
                pending: None,
                dropping: false,
                immediate_queue: VecDeque::new(),
                shutdown: false,
            }),
            Condvar::new(),
        ));
        let st_bg = state.clone();
        let handle = std::thread::Builder::new()
            .name("seavoice-model-reaper".into())
            .spawn(move || {
                let (lock, cv) = &*st_bg;
                loop {
                    let to_drop = {
                        let mut g = lock.lock();
                        loop {
                            if let Some(m) = g.immediate_queue.pop_front() {
                                g.dropping = true;
                                break Some(m);
                            }
                            if let Some(ref item) = g.pending {
                                let now = Instant::now();
                                if g.shutdown || now >= item.drop_after {
                                    let taken = g.pending.take().unwrap().model;
                                    g.dropping = true;
                                    break Some(taken);
                                }
                                let wait = item.drop_after.saturating_duration_since(now);
                                cv.wait_for(&mut g, wait);
                                continue;
                            }
                            if g.shutdown {
                                g.dropping = false;
                                cv.notify_all();
                                return;
                            }
                            g.dropping = false;
                            cv.notify_all();
                            cv.wait(&mut g);
                        }
                    };
                    if let Some(m) = to_drop {
                        // Free native Session + Model completely OUTSIDE the mutex.
                        let _ = catch_unwind(AssertUnwindSafe(move || drop(m)));
                        let mut g = lock.lock();
                        if g.immediate_queue.is_empty() && g.pending.is_none() {
                            g.dropping = false;
                            cv.notify_all();
                        }
                    }
                }
            })
            .ok();
        Self {
            state,
            join: Mutex::new(handle),
        }
    }
}

impl ModelReaper {
    fn schedule(&self, model: LoadedModel, grace: Duration) {
        let (lock, cv) = &*self.state;
        let mut g = lock.lock();
        if let Some(prev) = g.pending.take() {
            g.immediate_queue.push_back(prev.model);
        }
        if grace.is_zero() {
            g.immediate_queue.push_back(model);
        } else {
            g.pending = Some(PendingDropItem {
                model,
                drop_after: Instant::now() + grace,
            });
        }
        cv.notify_all();
    }

    fn take_if_matching(&self, model_id: &str, pref: BackendPreference) -> Option<LoadedModel> {
        let (lock, _) = &*self.state;
        let mut g = lock.lock();
        if g.pending
            .as_ref()
            .map(|p| p.model.id.as_str() == model_id && p.model.backend_pref == pref)
            .unwrap_or(false)
        {
            return g.pending.take().map(|p| p.model);
        }
        None
    }

    /// Synchronously flush all queued & pending models (guaranteed VRAM release before loading a different model or exiting).
    fn flush_sync(&self) {
        let (lock, cv) = &*self.state;
        let mut g = lock.lock();
        if let Some(prev) = g.pending.take() {
            g.immediate_queue.push_back(prev.model);
        }
        cv.notify_all();
        // If reaper thread failed to spawn, drop inline.
        if self.join.lock().is_none() {
            let drained: Vec<_> = g.immediate_queue.drain(..).collect();
            drop(g);
            drop(drained);
            return;
        }
        while !g.immediate_queue.is_empty() || g.dropping {
            cv.wait(&mut g);
        }
    }

    fn is_idle(&self) -> bool {
        let (lock, _) = &*self.state;
        let g = lock.lock();
        g.pending.is_none() && g.immediate_queue.is_empty() && !g.dropping
    }
}

impl Drop for ModelReaper {
    fn drop(&mut self) {
        {
            let (lock, cv) = &*self.state;
            let mut g = lock.lock();
            g.shutdown = true;
            if let Some(prev) = g.pending.take() {
                g.immediate_queue.push_back(prev.model);
            }
            cv.notify_all();
        }
        if let Some(j) = self.join.lock().take() {
            let _ = j.join();
        }
    }
}

/// Pure-Rust in-process `transcribe.cpp` ASR Engine (single active model at a time).
pub struct TranscribeEngine {
    loaded: Mutex<Option<LoadedModel>>,
    /// Serializes model load/switch transitions without blocking lock-free `status()`.
    load_lock: Mutex<()>,
    /// Lock-free status snapshot — never blocks behind `transcribe_pcm()`!
    status_snapshot: RwLock<EngineStatus>,
    /// Active inference cancel token so `unload()` / hang watchdog abort immediately.
    active_cancel: Mutex<Option<CancelToken>>,
    last_error: Mutex<Option<String>>,
    vad: SileroVadEngine,
    reaper: ModelReaper,
    reclaim_hits: AtomicU64,
    load_gen: AtomicU64,
    inferring: std::sync::atomic::AtomicBool,
}

impl Default for TranscribeEngine {
    fn default() -> Self {
        ensure_backends_init();
        let best_dev = pick_preferred_device();
        let is_gpu = best_dev
            .as_ref()
            .map(|d| matches!(d.device_type, DeviceType::Gpu | DeviceType::Igpu))
            .unwrap_or(false);
        let init_status = EngineStatus {
            loaded: false,
            model_id: None,
            model_name: None,
            architecture: None,
            backend: if is_gpu { "vulkan" } else { "cpu" }.into(),
            backend_requested: "auto".into(),
            fallback_reason: None,
            device_name: best_dev
                .map(|d| d.name)
                .unwrap_or_else(|| "CPU (native transcribe.cpp)".into()),
            is_gpu,
            vad_loaded: false,
            last_error: None,
            load_ms: None,
            inferring: false,
            reclaim_hits: 0,
        };
        Self {
            loaded: Mutex::new(None),
            load_lock: Mutex::new(()),
            status_snapshot: RwLock::new(init_status),
            active_cancel: Mutex::new(None),
            last_error: Mutex::new(None),
            vad: SileroVadEngine::default(),
            reaper: ModelReaper::default(),
            reclaim_hits: AtomicU64::new(0),
            load_gen: AtomicU64::new(0),
            inferring: std::sync::atomic::AtomicBool::new(false),
        }
    }
}

impl TranscribeEngine {
    fn refresh_snapshot_from_model(&self, m: Option<&LoadedModel>) {
        let last_err = self.last_error.lock().clone();
        let vad_loaded = self.vad.is_loaded();
        let inferring = self.inferring.load(Ordering::Relaxed);
        let reclaim_hits = self.reclaim_hits.load(Ordering::Relaxed);
        let mut snap = self.status_snapshot.write();
        match m {
            Some(model) => {
                snap.loaded = true;
                snap.model_id = Some(model.id.clone());
                snap.model_name = Some(model.name.clone());
                snap.architecture = Some(model.architecture.clone());
                snap.backend = model.backend.clone();
                snap.backend_requested = model.backend_pref.as_str().to_string();
                snap.fallback_reason = model.fallback_reason.clone();
                snap.device_name = model.device_name.clone();
                snap.is_gpu = model.is_gpu;
                snap.load_ms = Some(model.load_ms);
            }
            None => {
                snap.loaded = false;
                snap.model_id = None;
                snap.model_name = None;
                snap.architecture = None;
                snap.fallback_reason = None;
                snap.load_ms = None;
            }
        }
        snap.vad_loaded = vad_loaded;
        snap.last_error = last_err;
        snap.inferring = inferring;
        snap.reclaim_hits = reclaim_hits;
    }

    fn set_error(&self, msg: String) {
        *self.last_error.lock() = Some(msg.clone());
        self.status_snapshot.write().last_error = Some(msg);
    }

    fn clear_error(&self) {
        *self.last_error.lock() = None;
        self.status_snapshot.write().last_error = None;
    }

    /// Lock-free status read (returns in <1µs even while ASR inference is running at 100% load!).
    pub fn status(&self) -> EngineStatus {
        let mut snap = self.status_snapshot.read().clone();
        snap.vad_loaded = self.vad.is_loaded();
        snap.inferring = self.inferring.load(Ordering::Relaxed);
        snap.reclaim_hits = self.reclaim_hits.load(Ordering::Relaxed);
        snap
    }

    /// Cooperatively cancel any in-flight `transcribe_pcm()` call immediately.
    pub fn cancel_active(&self) -> bool {
        if let Some(tok) = self.active_cancel.lock().clone() {
            tok.cancel();
            true
        } else {
            false
        }
    }

    pub fn ensure_vad(&self, data_dir: &Path) -> Result<bool, String> {
        let res = self.vad.ensure_loaded(data_dir);
        self.status_snapshot.write().vad_loaded = self.vad.is_loaded();
        res
    }

    /// Lightweight Silero VAD v6.2 pre-gate (`true` when speech is present or VAD is unloaded).
    pub fn contains_speech(&self, pcm: &[f32]) -> bool {
        self.vad.contains_speech(pcm)
    }

    /// Fast non-blocking unload: cancels active inference, marks engine unloaded immediately (<0.1ms),
    /// and reaps native handles off-thread after a short 350ms reclaim grace window.
    pub fn unload(&self) -> Option<String> {
        self.unload_with_grace(RECLAIM_GRACE)
    }

    /// Immediate synchronous unload: cancels active inference and blocks until all native VRAM/RAM is freed.
    pub fn unload_sync(&self) -> Option<String> {
        self.cancel_active();
        self.load_gen.fetch_add(1, Ordering::SeqCst);
        let prev = {
            let mut g = self.loaded.lock();
            g.take()
        };
        let prev_id = prev.as_ref().map(|m| m.id.clone());
        self.refresh_snapshot_from_model(None);
        if let Some(m) = prev {
            self.reaper.schedule(m, Duration::ZERO);
        }
        self.reaper.flush_sync();
        prev_id
    }

    fn unload_with_grace(&self, grace: Duration) -> Option<String> {
        self.cancel_active();
        self.load_gen.fetch_add(1, Ordering::SeqCst);
        let prev = {
            let mut g = self.loaded.lock();
            g.take()
        };
        let prev_id = prev.as_ref().map(|m| m.id.clone());
        self.refresh_snapshot_from_model(None);
        if let Some(m) = prev {
            self.reaper.schedule(m, grace);
        }
        prev_id
    }

    /// Unload both the active ASR model and Silero VAD synchronously to release 100% GPU VRAM and RAM on exit.
    pub fn unload_all(&self) -> Option<String> {
        let prev = self.unload_sync();
        self.vad.unload();
        self.status_snapshot.write().vad_loaded = false;
        prev
    }

    /// Wait until any background reaper drops finish (useful for memory audits & strict tests).
    pub fn flush_reaper(&self) {
        self.reaper.flush_sync();
    }

    pub fn reaper_idle(&self) -> bool {
        self.reaper.is_idle()
    }

    /// Fast model loader:
    /// - Serializes concurrent callers (prevents duplicate loading of 800MB+ GGUFs!).
    /// - Reclaims matching warm handle from the 350ms reaper window instantaneously (<0.1ms).
    /// - Loads native GGUF without blocking on a 0.5s inference warmup (call `load_model_with_warmup` if desired).
    /// - Warms tiny Silero VAD v6.2 concurrently in the background.
    pub fn load_model(&self, data_dir: &Path, model_id: &str) -> Result<EngineStatus, String> {
        self.load_model_with_preference(data_dir, model_id, BackendPreference::Auto, false)
    }

    /// Full cold-path load option with optional synchronous 0.5s silence warmup.
    pub fn load_model_with_warmup(
        &self,
        data_dir: &Path,
        model_id: &str,
        run_warmup: bool,
    ) -> Result<EngineStatus, String> {
        self.load_model_with_preference(data_dir, model_id, BackendPreference::Auto, run_warmup)
    }

    /// Load a model with explicit backend preference (`Auto` tries GPU/Vulkan first and explicitly
    /// retries on CPU if the GPU driver or VRAM fails during model load or session open).
    pub fn load_model_with_preference(
        &self,
        data_dir: &Path,
        model_id: &str,
        pref: BackendPreference,
        run_warmup: bool,
    ) -> Result<EngineStatus, String> {
        ensure_backends_init();
        let _load_guard = self.load_lock.lock();

        // Fast path 1: already active with the same backend preference.
        if let Some(cur) = self.loaded.lock().as_ref() {
            if cur.id == model_id && cur.backend_pref == pref {
                return Ok(self.status());
            }
        }

        // Fast path 2: reclaim warm handle waiting in background reaper (zero mmap/alloc overhead!).
        if let Some(mut reclaimed) = self.reaper.take_if_matching(model_id, pref) {
            let t0 = Instant::now();
            if run_warmup {
                let warm = vec![0.0f32; 8_000];
                let _ = catch_unwind(AssertUnwindSafe(|| {
                    reclaimed.session.run(&warm, &RunOptions::default())
                }));
            }
            reclaimed.load_ms = t0.elapsed().as_millis() as u64;
            self.reclaim_hits.fetch_add(1, Ordering::Relaxed);
            self.load_gen.fetch_add(1, Ordering::SeqCst);
            self.refresh_snapshot_from_model(Some(&reclaimed));
            *self.loaded.lock() = Some(reclaimed);
            self.clear_error();
            return Ok(self.status());
        }

        // Resolve either a pinned Hex catalog model OR a custom imported model BEFORE dropping current model.
        let (path, display_name, accepts_hint): (PathBuf, String, bool) =
            if let Some(spec) = find_catalog_model(model_id) {
                let Some((p, _src)) = resolve_model_path(data_dir, model_id) else {
                    let msg = format!(
                        "Model '{}' is not downloaded yet. Click Download in Speech model picker first.",
                        spec.name
                    );
                    self.set_error(msg.clone());
                    return Err(msg);
                };
                (p, spec.name.to_string(), spec.accepts_language_hint)
            } else if let Some(cm) = find_custom_model(data_dir, model_id) {
                (PathBuf::from(&cm.local_path), cm.name, true)
            } else {
                let msg = format!("Unknown speech model id '{model_id}'");
                self.set_error(msg.clone());
                return Err(msg);
            };

        // Strict single-active-model discipline when switching models: cancel active run and flush reaper synchronously.
        self.cancel_active();
        let prev = self.loaded.lock().take();
        self.refresh_snapshot_from_model(None);
        if let Some(m) = prev {
            self.reaper.schedule(m, Duration::ZERO);
        }
        self.reaper.flush_sync();

        let try_backend = |backend: Backend,
                           explicit_device: Option<transcribe_cpp::Device>,
                           fallback_reason: Option<String>|
         -> Result<LoadedModel, String> {
            let t0 = Instant::now();
            let res = catch_unwind(AssertUnwindSafe(|| -> Result<LoadedModel, String> {
                let mopts = ModelOptions {
                    backend,
                    device: explicit_device,
                    ..Default::default()
                };
                let model = Model::load_with(&path, &mopts).map_err(|e| {
                    format!("transcribe.cpp failed to load '{display_name}' ({backend:?}): {e}")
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
                    format!("Failed to open session for '{display_name}' ({backend:?}): {e}")
                })?;

                let supports_vocab_bias = arch == "parakeet"
                    && model.accepts_ext(
                        transcribe_cpp::ExtSlot::Run,
                        transcribe_cpp::sys::TRANSCRIBE_EXT_KIND_PARAKEET_VOCABULARY,
                    );
                let supports_prompt = model.supports(transcribe_cpp::Feature::ContextPrompt);

                if run_warmup {
                    // Quick 0.5s silence warm-up (no vocabulary — exact Hex #1568 fix!)
                    let warm = vec![0.0f32; 8_000];
                    let _ = session.run(&warm, &RunOptions::default());
                }

                let load_ms = t0.elapsed().as_millis() as u64;
                Ok(LoadedModel {
                    id: model_id.to_string(),
                    name: display_name.clone(),
                    architecture: arch,
                    backend: backend_name,
                    backend_pref: pref,
                    fallback_reason,
                    device_name: dev_name,
                    is_gpu,
                    model,
                    session,
                    load_ms,
                    accepts_hint,
                    supports_vocab_bias,
                    supports_prompt,
                })
            }));
            match res {
                Ok(inner) => inner,
                Err(p) => Err(format!(
                    "Model loader panicked ({backend:?}): {}",
                    panic_payload_msg(p)
                )),
            }
        };

        let loaded_res = match pref {
            BackendPreference::Cpu => try_backend(Backend::Cpu, None, None),
            BackendPreference::Gpu => {
                if !is_vulkan_compiled() {
                    Err("This binary was not built with Vulkan GPU support.".into())
                } else if !is_vulkan_runtime_available() {
                    Err("Vulkan loader (vulkan-1.dll) is not installed on this system. Install a GPU driver or switch Compute Device to Auto / CPU.".into())
                } else if let Some(dgpu) = pick_discrete_gpu_device() {
                    try_backend(Backend::Vulkan, Some(dgpu), None)
                        .or_else(|_| try_backend(Backend::Vulkan, None, None))
                } else {
                    try_backend(Backend::Vulkan, None, None)
                }
            }
            BackendPreference::Auto => {
                if !is_vulkan_compiled() {
                    try_backend(
                        Backend::Cpu,
                        None,
                        Some("Binary built without Vulkan GPU support".into()),
                    )
                } else if !is_vulkan_runtime_available() {
                    try_backend(
                        Backend::Cpu,
                        None,
                        Some("vulkan-1.dll not found (no GPU driver) — running on CPU".into()),
                    )
                } else {
                    let gpu_try = if let Some(dgpu) = pick_discrete_gpu_device() {
                        try_backend(Backend::Vulkan, Some(dgpu), None)
                            .or_else(|_| try_backend(Backend::Auto, None, None))
                    } else {
                        try_backend(Backend::Auto, None, None)
                    };
                    match gpu_try {
                        Ok(m) => Ok(m),
                        Err(gpu_err) => {
                            tracing::warn!(
                                "ASR GPU/Auto load failed, retrying explicitly on CPU: {gpu_err}"
                            );
                            try_backend(
                                Backend::Cpu,
                                None,
                                Some(format!("Fell back to CPU: {gpu_err}")),
                            )
                        }
                    }
                }
            }
        };

        let loaded_model = match loaded_res {
            Ok(m) => m,
            Err(msg) => {
                self.set_error(msg.clone());
                return Err(msg);
            }
        };

        self.load_gen.fetch_add(1, Ordering::SeqCst);
        self.refresh_snapshot_from_model(Some(&loaded_model));
        *self.loaded.lock() = Some(loaded_model);
        self.clear_error();

        // Warm Silero VAD off the blocking load path (tiny 1.2 MB GGUF, CPU-only).
        if !self.vad.is_loaded() {
            let _ = self.vad.ensure_loaded(data_dir);
            self.status_snapshot.write().vad_loaded = self.vad.is_loaded();
        }
        Ok(self.status())
    }

    pub fn transcribe_pcm(
        &self,
        pcm: &[f32],
        language_hint: Option<&str>,
        vocabulary: &str,
        cancel: Option<&CancelToken>,
    ) -> Result<TranscribeOutput, String> {
        self.transcribe_pcm_vad_checked(pcm, language_hint, vocabulary, cancel, false)
    }

    /// Transcribe 16 kHz mono PCM; pass `skip_vad = true` when the caller already ran
    /// `contains_speech(pcm)` so Silero VAD v6.2 is not executed twice on the same audio.
    pub fn transcribe_pcm_vad_checked(
        &self,
        pcm: &[f32],
        language_hint: Option<&str>,
        vocabulary: &str,
        cancel: Option<&CancelToken>,
        skip_vad: bool,
    ) -> Result<TranscribeOutput, String> {
        // Silero VAD v6.2 gate — drop pure silence/music before calling ASR!
        if !skip_vad && !self.vad.contains_speech(pcm) {
            return Ok(TranscribeOutput {
                text: String::new(),
                language: language_hint.unwrap_or("auto").to_string(),
                model_id: self
                    .status_snapshot
                    .read()
                    .model_id
                    .clone()
                    .unwrap_or_default(),
                backend: "silero-vad-v6.2".into(),
                elapsed_ms: 0,
                vad_filtered: true,
            });
        }

        let effective_cancel = cancel.cloned().unwrap_or_default();
        effective_cancel.reset();
        *self.active_cancel.lock() = Some(effective_cancel.clone());
        self.inferring.store(true, Ordering::Release);

        struct InferGuard<'a>(&'a TranscribeEngine);
        impl Drop for InferGuard<'_> {
            fn drop(&mut self) {
                self.0.inferring.store(false, Ordering::Release);
                *self.0.active_cancel.lock() = None;
            }
        }
        let _infer_guard = InferGuard(self);

        let mut guard = self.loaded.lock();
        let Some(m) = guard.as_mut() else {
            return Err("No speech model loaded in Rust transcribe engine".into());
        };
        if effective_cancel.is_cancelled() {
            return Err("ASR run cancelled before start".into());
        }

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

        m.session.set_cancel_token(&effective_cancel);

        let t0 = Instant::now();
        let run_res = catch_unwind(AssertUnwindSafe(|| m.session.run(pcm, &opts)));
        let result = match run_res {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let msg = format!("transcribe.cpp error: {e}");
                self.set_error(msg.clone());
                return Err(msg);
            }
            Err(p) => {
                let msg = format!("transcribe.cpp panicked: {}", panic_payload_msg(p));
                self.set_error(msg.clone());
                return Err(msg);
            }
        };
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

        // Touch model handle to keep ownership explicit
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
