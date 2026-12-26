//! True Windows 10 (20348+) / Windows 11 per-app Process Loopback capture via
//! `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, ...)`.
//! Isolates a single target process tree's audio stream (e.g. only `vlc.exe` or `chrome.exe`),
//! preventing other simultaneous apps (like Discord notifications) from bleeding into subtitles.

#![cfg(windows)]

use crate::NativeError;
use std::mem::ManuallyDrop;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::{Duration, Instant};
use windows::core::{implement, Interface, HRESULT, PCWSTR};
use windows::Win32::Media::Audio::{
    ActivateAudioInterfaceAsync, IActivateAudioInterfaceAsyncOperation,
    IActivateAudioInterfaceCompletionHandler, IActivateAudioInterfaceCompletionHandler_Impl,
    IAudioCaptureClient, IAudioClient, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_SHARED,
    AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM, AUDCLNT_STREAMFLAGS_LOOPBACK,
    AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY, AUDIOCLIENT_ACTIVATION_PARAMS,
    AUDIOCLIENT_ACTIVATION_PARAMS_0, AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
    AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS, PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
    VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, WAVEFORMATEX, WAVE_FORMAT_PCM,
};
use windows::Win32::System::Com::StructuredStorage::{PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0};
use windows::Win32::System::Com::{
    CoInitializeEx, CoUninitialize, BLOB, COINIT_MULTITHREADED,
};
use windows::Win32::System::Variant::VT_BLOB;

const TARGET_SAMPLE_RATE: u32 = 16_000;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;

#[implement(IActivateAudioInterfaceCompletionHandler)]
struct ActivationHandler {
    tx: Mutex<Option<mpsc::Sender<Result<IAudioClient, String>>>>,
}

impl IActivateAudioInterfaceCompletionHandler_Impl for ActivationHandler_Impl {
    fn ActivateCompleted(
        &self,
        op: windows_core::Ref<'_, IActivateAudioInterfaceAsyncOperation>,
    ) -> windows::core::Result<()> {
        let result = (|| -> Result<IAudioClient, String> {
            let op = op
                .as_ref()
                .ok_or_else(|| "missing async activation operation".to_string())?;
            let mut hr = HRESULT(0);
            let mut unk = None;
            unsafe {
                op.GetActivateResult(&mut hr, &mut unk)
                    .map_err(|e| format!("GetActivateResult failed: {e}"))?;
            }
            if hr.is_err() {
                return Err(format!("Process loopback activation HRESULT: {hr:?}"));
            }
            let unk = unk.ok_or_else(|| "null IAudioClient returned".to_string())?;
            unk.cast::<IAudioClient>()
                .map_err(|e| format!("cast to IAudioClient failed: {e}"))
        })();
        if let Ok(mut guard) = self.tx.lock() {
            if let Some(tx) = guard.take() {
                let _ = tx.send(result);
            }
        }
        Ok(())
    }
}

/// Resolve an app name (e.g. `"vlc.exe"` or `"chrome"`) to its active audio session PID.
pub fn find_audio_app_pid(app_name: &str) -> Option<u32> {
    find_audio_app_pids(app_name).into_iter().next()
}

/// Resolve all matching audio session PIDs for an app name, preferring active sessions first.
pub fn find_audio_app_pids(app_name: &str) -> Vec<u32> {
    let needle = app_name.trim().to_ascii_lowercase();
    if needle.is_empty() || needle == "all" {
        return Vec::new();
    }
    let stem = needle.strip_suffix(".exe").unwrap_or(&needle);
    let mut pids = crate::winrt_native::list_coreaudio_app_pids(&needle, stem);
    if pids.is_empty() {
        let apps = crate::list_active_audio_apps();
        for a in apps {
            let p = a.process_name.to_ascii_lowercase();
            let d = a.display_name.to_ascii_lowercase();
            if p == needle || d == stem || p.contains(stem) {
                if !pids.contains(&a.pid) {
                    pids.push(a.pid);
                }
            }
        }
    }
    pids
}

/// Running handle for a per-PID Windows process-loopback audio capture thread.
/// Supports instant (<1ms) Pause/Resume without tearing down the Windows audio client.
pub struct ProcessLoopbackSession {
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    flush_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    pub target_pid: u32,
}

/// Fast linear downmix + resample from `src_rate` to 16 kHz mono (used only when
/// Windows refuses 16 kHz mono AUTOCONVERTPCM and falls back to 48 kHz stereo).
fn resample_mono_to_16k(mono: &[f32], src_rate: u32, out: &mut Vec<f32>) {
    out.clear();
    if mono.is_empty() || src_rate == 0 {
        return;
    }
    if src_rate == TARGET_SAMPLE_RATE {
        out.extend_from_slice(mono);
        return;
    }
    // Exact 3:1 low-pass box/triangle decimation for 48 kHz -> 16 kHz
    if src_rate == 48_000 {
        let n = mono.len() / 3;
        out.reserve(n);
        for i in 0..n {
            let b = i * 3;
            out.push((mono[b] + mono[b + 1] + mono[b + 2]) * (1.0 / 3.0));
        }
        return;
    }
    let ratio = src_rate as f64 / TARGET_SAMPLE_RATE as f64;
    let out_len = ((mono.len() as f64) / ratio).floor() as usize;
    out.reserve(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let a = mono[idx];
        let b = mono.get(idx + 1).copied().unwrap_or(a);
        out.push(a + (b - a) * frac);
    }
}

impl ProcessLoopbackSession {
    /// Start capturing ONLY `target_pid` (and its child processes) as 16 kHz mono f32 PCM.
    pub fn start(
        target_pid: u32,
        mut on_pcm_16k: impl FnMut(&[f32]) + Send + 'static,
    ) -> Result<Self, NativeError> {
        if target_pid == 0 {
            return Err(NativeError::Os("target_pid must be > 0".into()));
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let paused_flag = Arc::new(AtomicBool::new(false));
        let flush_flag = Arc::new(AtomicBool::new(false));
        let alive_flag = Arc::new(AtomicBool::new(true));
        let stop_thread = stop_flag.clone();
        let paused_thread = paused_flag.clone();
        let flush_thread = flush_flag.clone();
        let alive_thread = alive_flag.clone();
        let (ready_tx, ready_rx) = mpsc::channel::<Result<(), String>>();

        let join = std::thread::Builder::new()
            .name(format!("seavoice-procloop-{target_pid}"))
            .spawn(move || unsafe {
                struct AliveGuard(Arc<AtomicBool>);
                impl Drop for AliveGuard {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let _alive = AliveGuard(alive_thread);

                // Initialize COM MTA cleanly and guarantee ALL COM objects are dropped
                // strictly BEFORE CoUninitialize() (dropping COM interfaces after
                // CoUninitialize triggers access violations on Windows!).
                let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
                let should_uninit = com_hr.is_ok();

                {
                    let init_res = activate_and_initialize(target_pid);
                    let (client, capture, is_float, channels, src_rate) = match init_res {
                        Ok(tuple) => tuple,
                        Err(e) => {
                            let _ = ready_tx.send(Err(e));
                            if should_uninit {
                                CoUninitialize();
                            }
                            return;
                        }
                    };
                    if let Err(e) = client.Start() {
                        let _ = ready_tx.send(Err(format!("IAudioClient::Start failed: {e}")));
                        drop(capture);
                        drop(client);
                        if should_uninit {
                            CoUninitialize();
                        }
                        return;
                    }
                    let _ = ready_tx.send(Ok(()));

                    let mut mono_buf = Vec::<f32>::with_capacity(4096);
                    let mut pcm16k_buf = Vec::<f32>::with_capacity(4096);
                    let silent_100ms = vec![0.0f32; 1600];
                    let mut last_packet_at = Instant::now();
                    let mut idle_silence_ticks = 0u32;

                    while !stop_thread.load(Ordering::Relaxed) {
                        if flush_thread.swap(false, Ordering::AcqRel) {
                            // Feed brief silence so downstream SpeechSegmenter flushes cleanly on pause.
                            for _ in 0..8 {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                    || on_pcm_16k(&silent_100ms),
                                ));
                            }
                            idle_silence_ticks = 20;
                            continue;
                        }

                        let mut pkt_frames = match capture.GetNextPacketSize() {
                            Ok(n) => n,
                            Err(_) => break,
                        };
                        if pkt_frames == 0 {
                            std::thread::sleep(Duration::from_millis(10));
                            // When the target app pauses playback, WASAPI stops delivering packets.
                            // Feed bounded silence ticks so SpeechSegmenter flushes the trailing utterance
                            // promptly instead of holding it forever!
                            if !paused_thread.load(Ordering::Relaxed)
                                && idle_silence_ticks < 20
                                && last_packet_at.elapsed() >= Duration::from_millis(100)
                            {
                                last_packet_at = Instant::now();
                                idle_silence_ticks += 1;
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(
                                    || on_pcm_16k(&silent_100ms),
                                ));
                            }
                            continue;
                        }
                        let is_paused = paused_thread.load(Ordering::Relaxed);
                        while pkt_frames > 0 && !stop_thread.load(Ordering::Relaxed) {
                            let mut data_ptr = std::ptr::null_mut();
                            let mut frames_read = 0u32;
                            let mut flags = 0u32;
                            if capture
                                .GetBuffer(&mut data_ptr, &mut frames_read, &mut flags, None, None)
                                .is_err()
                            {
                                break;
                            }
                            if frames_read > 0 && !is_paused {
                                mono_buf.clear();
                                let is_silent = (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0
                                    || data_ptr.is_null();
                                if is_silent {
                                    mono_buf.resize(frames_read as usize, 0.0);
                                } else if is_float {
                                    let total = frames_read as usize * channels;
                                    let slice =
                                        std::slice::from_raw_parts(data_ptr as *const f32, total);
                                    for frame in slice.chunks_exact(channels) {
                                        let sum: f32 = frame.iter().copied().sum();
                                        mono_buf.push(sum / channels as f32);
                                    }
                                } else {
                                    let total = frames_read as usize * channels;
                                    let slice =
                                        std::slice::from_raw_parts(data_ptr as *const i16, total);
                                    for frame in slice.chunks_exact(channels) {
                                        let sum: f32 =
                                            frame.iter().map(|&s| s as f32 / 32768.0).sum();
                                        mono_buf.push(sum / channels as f32);
                                    }
                                }
                                let _ = capture.ReleaseBuffer(frames_read);
                                last_packet_at = Instant::now();
                                idle_silence_ticks = 0;

                                if !mono_buf.is_empty() {
                                    resample_mono_to_16k(&mono_buf, src_rate, &mut pcm16k_buf);
                                    if !pcm16k_buf.is_empty() {
                                        let _ = std::panic::catch_unwind(
                                            std::panic::AssertUnwindSafe(|| {
                                                on_pcm_16k(&pcm16k_buf);
                                            }),
                                        );
                                    }
                                }
                            } else {
                                let _ = capture.ReleaseBuffer(frames_read);
                            }
                            pkt_frames = capture.GetNextPacketSize().unwrap_or(0);
                        }
                    }

                    // Flush any remaining speech on stop
                    for _ in 0..8 {
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            on_pcm_16k(&silent_100ms);
                        }));
                    }

                    let _ = client.Stop();
                    // Explicitly drop COM objects BEFORE CoUninitialize()!
                    drop(capture);
                    drop(client);
                }

                if should_uninit {
                    CoUninitialize();
                }
            })
            .map_err(|e| NativeError::Os(format!("spawn process loopback thread: {e}")))?;

        match ready_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(Ok(())) => Ok(Self {
                stop_flag,
                paused_flag,
                flush_flag,
                alive_flag,
                join: Some(join),
                target_pid,
            }),
            Ok(Err(e)) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = join.join();
                Err(NativeError::Os(e))
            }
            Err(_) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = join.join();
                Err(NativeError::Os(
                    "Timed out waiting for Windows process loopback activation".into(),
                ))
            }
        }
    }

    pub fn set_paused(&self, paused: bool) {
        let was_paused = self.paused_flag.swap(paused, Ordering::AcqRel);
        if paused && !was_paused {
            self.flush_flag.store(true, Ordering::Release);
        }
    }

    pub fn is_paused(&self) -> bool {
        self.paused_flag.load(Ordering::Acquire)
    }

    pub fn is_alive(&self) -> bool {
        self.alive_flag.load(Ordering::Acquire)
    }

    pub fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(j) = self.join.take() {
            let _ = j.join();
        }
    }
}

impl Drop for ProcessLoopbackSession {
    fn drop(&mut self) {
        self.stop();
    }
}

unsafe fn activate_and_initialize(
    target_pid: u32,
) -> Result<(IAudioClient, IAudioCaptureClient, bool, usize, u32), String> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: target_pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };

    // CRITICAL: Wrap `PROPVARIANT` in `ManuallyDrop`!
    // `PROPVARIANT::drop()` calls `PropVariantClear()`, which calls `CoTaskMemFree(pBlobData)`
    // for `VT_BLOB`. Because `pBlobData` points to stack-allocated `params`, letting `prop`
    // drop normally causes `STATUS_HEAP_CORRUPTION` (0xC0000374) and immediately aborts the app!
    let mut inner = PROPVARIANT_0_0::default();
    inner.vt = VT_BLOB;
    inner.Anonymous.blob = BLOB {
        cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
        pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS) as *mut u8,
    };
    let prop = ManuallyDrop::new(PROPVARIANT {
        Anonymous: PROPVARIANT_0 {
            Anonymous: ManuallyDrop::new(inner),
        },
    });

    unsafe {
        let (tx, rx) = mpsc::channel();
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler {
            tx: Mutex::new(Some(tx)),
        }
        .into();

        let op = ActivateAudioInterfaceAsync(
            PCWSTR(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK.as_ptr()),
            &IAudioClient::IID,
            Some(&*prop),
            &handler,
        )
        .map_err(|e| format!("ActivateAudioInterfaceAsync failed: {e}"))?;

        let client_res = rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "Process loopback activation timed out".to_string())?;
        // Release async op & handler before `params` leaves scope.
        drop(op);
        drop(handler);
        let client = client_res?;

        let stream_flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // 100ms buffer (1,000,000 * 100ns units)
        let buffer_duration = 1_000_000i64;

        // Try cleanest/lowest-RAM formats first, falling back to 48 kHz stereo for strict drivers.
        let candidates: &[(bool, u16, u32)] = &[
            (true, 1, 16_000),
            (false, 1, 16_000),
            (true, 2, 48_000),
            (false, 2, 48_000),
            (false, 2, 44_100),
        ];

        let mut chosen: Option<(bool, usize, u32)> = None;
        let mut last_init_err = String::new();
        for &(is_float, ch, sr) in candidates {
            let bytes_per_sample: u16 = if is_float { 4 } else { 2 };
            let block_align = ch * bytes_per_sample;
            let fmt = WAVEFORMATEX {
                wFormatTag: if is_float {
                    WAVE_FORMAT_IEEE_FLOAT
                } else {
                    WAVE_FORMAT_PCM as u16
                },
                nChannels: ch,
                nSamplesPerSec: sr,
                nAvgBytesPerSec: sr * block_align as u32,
                nBlockAlign: block_align,
                wBitsPerSample: bytes_per_sample * 8,
                cbSize: 0,
            };
            match client.Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                stream_flags,
                buffer_duration,
                0,
                &fmt,
                None,
            ) {
                Ok(()) => {
                    chosen = Some((is_float, ch as usize, sr));
                    break;
                }
                Err(e) => {
                    last_init_err = format!("{e}");
                }
            }
        }

        let (is_float, channels, src_rate) = chosen
            .ok_or_else(|| format!("IAudioClient::Initialize failed on all formats: {last_init_err}"))?;

        let capture: IAudioCaptureClient = client
            .GetService()
            .map_err(|e| format!("GetService(IAudioCaptureClient) failed: {e}"))?;
        Ok((client, capture, is_float, channels, src_rate))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn find_audio_app_pid_handles_empty_and_missing_cleanly() {
        assert_eq!(find_audio_app_pid(""), None);
        assert_eq!(find_audio_app_pid("all"), None);
        assert_eq!(find_audio_app_pid("__seavoice_nonexistent_app__.exe"), None);
        assert!(find_audio_app_pids("__seavoice_nonexistent_app__.exe").is_empty());
        assert!(ProcessLoopbackSession::start(0, |_| {}).is_err());
    }

    #[test]
    fn process_loopback_activates_on_current_process_without_heap_corruption() {
        // Real Windows regression test for the PROPVARIANT VT_BLOB stack-free crash!
        // Activating process loopback on our own PID (or any live PID) must NEVER crash
        // with STATUS_HEAP_CORRUPTION (0xC0000374) and must start & stop cleanly.
        let pid = std::process::id();
        let res = ProcessLoopbackSession::start(pid, |_| {});
        if let Ok(mut sess) = res {
            assert!(sess.is_alive());
            sess.set_paused(true);
            assert!(sess.is_paused());
            sess.set_paused(false);
            std::thread::sleep(Duration::from_millis(60));
            sess.stop();
            assert!(!sess.is_alive());
        }
    }
}
