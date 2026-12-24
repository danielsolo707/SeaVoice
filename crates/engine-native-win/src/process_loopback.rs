//! True Windows 10 (20348+) / Windows 11 per-app Process Loopback capture via
//! `ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, ...)`.
//! Isolates a single target process tree's audio stream (e.g. only `vlc.exe` or `chrome.exe`),
//! preventing other simultaneous apps (like Discord notifications) from bleeding into subtitles.

#![cfg(windows)]

use crate::NativeError;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc, Arc, Mutex,
};
use std::time::Duration;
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

const CAPTURE_SAMPLE_RATE: u32 = 16_000;
const CAPTURE_CHANNELS: u16 = 1;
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
            let op = op.as_ref().ok_or_else(|| "missing async activation operation".to_string())?;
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
    let needle = app_name.trim().to_ascii_lowercase();
    if needle.is_empty() || needle == "all" {
        return None;
    }
    let stem = needle.strip_suffix(".exe").unwrap_or(&needle);
    let apps = crate::list_active_audio_apps();
    apps.into_iter()
        .find(|a| {
            let p = a.process_name.to_ascii_lowercase();
            let d = a.display_name.to_ascii_lowercase();
            p == needle || d == stem || p.contains(stem)
        })
        .map(|a| a.pid)
}

/// Running handle for a per-PID Windows process-loopback audio capture thread.
/// Supports instant (<1ms) Pause/Resume without tearing down the Windows audio client.
pub struct ProcessLoopbackSession {
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
    pub target_pid: u32,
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
        let alive_flag = Arc::new(AtomicBool::new(true));
        let stop_thread = stop_flag.clone();
        let paused_thread = paused_flag.clone();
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
                let _ = CoInitializeEx(None, COINIT_MULTITHREADED);

                let init_res = activate_and_initialize(target_pid);
                let (client, capture, is_float, channels) = match init_res {
                    Ok(tuple) => tuple,
                    Err(e) => {
                        let _ = ready_tx.send(Err(e));
                        CoUninitialize();
                        return;
                    }
                };
                if let Err(e) = client.Start() {
                    let _ = ready_tx.send(Err(format!("IAudioClient::Start failed: {e}")));
                    CoUninitialize();
                    return;
                }
                let _ = ready_tx.send(Ok(()));

                let mut scratch = Vec::<f32>::with_capacity(4096);
                while !stop_thread.load(Ordering::Relaxed) {
                    let mut pkt_frames = match capture.GetNextPacketSize() {
                        Ok(n) => n,
                        Err(_) => break,
                    };
                    if pkt_frames == 0 {
                        std::thread::sleep(Duration::from_millis(8));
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
                            scratch.clear();
                            if (flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32) != 0 || data_ptr.is_null() {
                                scratch.resize(frames_read as usize, 0.0);
                            } else if is_float {
                                let total = frames_read as usize * channels;
                                let slice = std::slice::from_raw_parts(data_ptr as *const f32, total);
                                for frame in slice.chunks_exact(channels) {
                                    let sum: f32 = frame.iter().copied().sum();
                                    scratch.push(sum / channels as f32);
                                }
                            } else {
                                let total = frames_read as usize * channels;
                                let slice = std::slice::from_raw_parts(data_ptr as *const i16, total);
                                for frame in slice.chunks_exact(channels) {
                                    let sum: f32 = frame.iter().map(|&s| s as f32 / 32768.0).sum();
                                    scratch.push(sum / channels as f32);
                                }
                            }
                            let _ = capture.ReleaseBuffer(frames_read);
                            if !scratch.is_empty() && !is_paused {
                                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                    on_pcm_16k(&scratch);
                                }));
                            }
                        } else {
                            let _ = capture.ReleaseBuffer(frames_read);
                        }
                        pkt_frames = capture.GetNextPacketSize().unwrap_or(0);
                    }
                }

                let _ = client.Stop();
                CoUninitialize();
            })
            .map_err(|e| NativeError::Os(format!("spawn process loopback thread: {e}")))?;

        match ready_rx.recv_timeout(Duration::from_secs(4)) {
            Ok(Ok(())) => Ok(Self {
                stop_flag,
                paused_flag,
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
        self.paused_flag.store(paused, Ordering::Release);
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
) -> Result<(IAudioClient, IAudioCaptureClient, bool, usize), String> {
    let mut params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: target_pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };

    let mut prop = PROPVARIANT::default();
    unsafe {
        let mut inner = PROPVARIANT_0_0::default();
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB {
            cbSize: std::mem::size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32,
            pBlobData: (&mut params as *mut AUDIOCLIENT_ACTIVATION_PARAMS) as *mut u8,
        };
        prop.Anonymous = PROPVARIANT_0 {
            Anonymous: std::mem::ManuallyDrop::new(inner),
        };

        let (tx, rx) = mpsc::channel();
        let handler: IActivateAudioInterfaceCompletionHandler = ActivationHandler {
            tx: Mutex::new(Some(tx)),
        }
        .into();

        let _op = ActivateAudioInterfaceAsync(
            PCWSTR(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK.as_ptr()),
            &IAudioClient::IID,
            Some(&prop),
            &handler,
        )
        .map_err(|e| format!("ActivateAudioInterfaceAsync failed: {e}"))?;

        let client = rx
            .recv_timeout(Duration::from_secs(3))
            .map_err(|_| "Process loopback activation timed out".to_string())??;

        // Request 16 kHz mono float32 with WASAPI auto-conversion (cleanest & lowest RAM).
        let fmt_float = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_IEEE_FLOAT,
            nChannels: CAPTURE_CHANNELS,
            nSamplesPerSec: CAPTURE_SAMPLE_RATE,
            nAvgBytesPerSec: CAPTURE_SAMPLE_RATE * CAPTURE_CHANNELS as u32 * 4,
            nBlockAlign: CAPTURE_CHANNELS * 4,
            wBitsPerSample: 32,
            cbSize: 0,
        };
        let stream_flags = AUDCLNT_STREAMFLAGS_LOOPBACK
            | AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM
            | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;
        // 100ms buffer (1,000,000 * 100ns units)
        let buffer_duration = 1_000_000i64;
        let (is_float, channels) = if client
            .Initialize(
                AUDCLNT_SHAREMODE_SHARED,
                stream_flags,
                buffer_duration,
                0,
                &fmt_float,
                None,
            )
            .is_ok()
        {
            (true, CAPTURE_CHANNELS as usize)
        } else {
            let fmt_pcm16 = WAVEFORMATEX {
                wFormatTag: WAVE_FORMAT_PCM as u16,
                nChannels: CAPTURE_CHANNELS,
                nSamplesPerSec: CAPTURE_SAMPLE_RATE,
                nAvgBytesPerSec: CAPTURE_SAMPLE_RATE * CAPTURE_CHANNELS as u32 * 2,
                nBlockAlign: CAPTURE_CHANNELS * 2,
                wBitsPerSample: 16,
                cbSize: 0,
            };
            client
                .Initialize(
                    AUDCLNT_SHAREMODE_SHARED,
                    stream_flags,
                    buffer_duration,
                    0,
                    &fmt_pcm16,
                    None,
                )
                .map_err(|e| format!("IAudioClient::Initialize failed: {e}"))?;
            (false, CAPTURE_CHANNELS as usize)
        };

        let capture: IAudioCaptureClient = client
            .GetService()
            .map_err(|e| format!("GetService(IAudioCaptureClient) failed: {e}"))?;
        Ok((client, capture, is_float, channels))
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
        assert!(ProcessLoopbackSession::start(0, |_| {}).is_err());
    }
}
