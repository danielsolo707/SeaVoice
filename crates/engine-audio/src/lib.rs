//! Real Windows WASAPI Dual-Channel Audio Capture Engine (`cpal`):
//! - Enumerates real system output devices (WASAPI Loopback "Them") & microphones ("You")
//! - Live linear resampling to 16kHz mono float32
//! - Real-time RMS / Peak / VAD telemetry broadcast + AdaptiveMaxSpeech utterance segmentation

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use engine_core::{AdaptiveMaxSpeech, MaxSpeechMode, SpeakerChannel};
use serde::{Deserialize, Serialize};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use thiserror::Error;
use tokio::sync::broadcast;

pub const TARGET_SAMPLE_RATE: u32 = 16_000;

#[derive(Error, Debug)]
pub enum AudioError {
    #[error("no audio device found: {0}")]
    DeviceNotFound(String),
    #[error("cpal build stream error: {0}")]
    BuildStream(#[from] cpal::BuildStreamError),
    #[error("cpal play stream error: {0}")]
    PlayStream(#[from] cpal::PlayStreamError),
    #[error("cpal config error: {0}")]
    Config(#[from] cpal::DefaultStreamConfigError),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioDeviceInfo {
    pub id: String,
    pub name: String,
    pub kind: String, // "loopback" | "mic"
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTelemetry {
    pub channel: SpeakerChannel,
    pub rms: f32,
    pub peak: f32,
    pub dbfs: f32,
    pub peak_dbfs: f32,
    pub speaking: bool,
    pub buffer_sec: f32,
    pub max_speech_sec: f32,
    pub device_name: String,
}

#[derive(Debug, Clone)]
pub struct CapturedSegment {
    pub utterance_id: u64,
    pub partial: bool,
    pub channel: SpeakerChannel,
    pub sample_rate: u32,
    pub samples: Vec<f32>,
    pub duration_sec: f32,
}

/// Enumerate real Windows WASAPI output devices (for Loopback) and input devices (microphones).
pub fn list_audio_devices() -> Vec<AudioDeviceInfo> {
    let host = cpal::default_host();
    let mut out = Vec::new();

    let default_out_name = host
        .default_output_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();
    if let Ok(outputs) = host.output_devices() {
        for (idx, dev) in outputs.enumerate() {
            if let Ok(name) = dev.name() {
                out.push(AudioDeviceInfo {
                    id: format!("out:{idx}:{name}"),
                    is_default: name == default_out_name,
                    name,
                    kind: "loopback".into(),
                });
            }
        }
    }

    let default_in_name = host
        .default_input_device()
        .and_then(|d| d.name().ok())
        .unwrap_or_default();
    if let Ok(inputs) = host.input_devices() {
        for (idx, dev) in inputs.enumerate() {
            if let Ok(name) = dev.name() {
                out.push(AudioDeviceInfo {
                    id: format!("in:{idx}:{name}"),
                    is_default: name == default_in_name,
                    name,
                    kind: "mic".into(),
                });
            }
        }
    }

    out
}

/// Downmix interleaved PCM to mono and resample linearly to 16kHz.
pub fn downmix_and_resample_16k(interleaved: &[f32], channels: usize, src_rate: u32) -> Vec<f32> {
    if interleaved.is_empty() || channels == 0 || src_rate == 0 {
        return Vec::new();
    }
    let frames = interleaved.len() / channels;
    let mut mono = Vec::with_capacity(frames);
    for f in 0..frames {
        let mut sum = 0.0f32;
        for c in 0..channels {
            sum += interleaved[f * channels + c];
        }
        mono.push(sum / channels as f32);
    }
    if src_rate == TARGET_SAMPLE_RATE {
        return mono;
    }
    let ratio = src_rate as f64 / TARGET_SAMPLE_RATE as f64;
    let out_len = ((mono.len() as f64) / ratio).floor() as usize;
    let mut resampled = Vec::with_capacity(out_len);
    for i in 0..out_len {
        let pos = i as f64 * ratio;
        let idx = pos as usize;
        let frac = (pos - idx as f64) as f32;
        let a = mono[idx];
        let b = mono.get(idx + 1).copied().unwrap_or(a);
        resampled.push(a + (b - a) * frac);
    }
    resampled
}

pub fn compute_rms_peak(samples: &[f32]) -> (f32, f32) {
    if samples.is_empty() {
        return (0.0, 0.0);
    }
    let mut sum_sq = 0.0f32;
    let mut peak = 0.0f32;
    for &s in samples {
        let a = s.abs();
        if a > peak {
            peak = a;
        }
        sum_sq += s * s;
    }
    ((sum_sq / samples.len() as f32).sqrt(), peak)
}

pub fn rms_to_dbfs(rms: f32) -> f32 {
    if rms <= 1e-6 {
        -60.0
    } else {
        (20.0 * rms.log10()).clamp(-60.0, 0.0)
    }
}

/// A soft-merged short onset expires after this much silence.
pub const SOFT_MERGE_MAX_SILENCE_SEC: f32 = 1.5;
/// Minimum tail speech emitted on capture stop.
pub const TAIL_MIN_SPEECH_SEC: f32 = 0.20;

/// Stateful speech segmenter combining energy VAD + LiveTranslate's Progressive Silence,
/// Adaptive Silence (P75), Backtrack Valley Split, and Short-Segment Soft-Merge.
pub struct SpeechSegmenter {
    pub channel: SpeakerChannel,
    pub energy_threshold: f32,
    pub silence_limit_sec: f32,
    pub partial_interval_sec: f32,
    pub adaptive: AdaptiveMaxSpeech,
    pub device_name: String,
    buffer: Vec<f32>,
    chunk_rms_history: Vec<(usize, f32)>,
    pause_history_sec: Vec<f32>,
    speaking: bool,
    silence_samples: usize,
    /// Silence accumulated while a soft-merged short onset waits in buffer.
    soft_merge_silence_samples: usize,
    utterance_id: u64,
    last_partial_samples: usize,
    peak_hold_dbfs: f32,
}

impl SpeechSegmenter {
    pub fn new(channel: SpeakerChannel, energy_threshold: f32, mode: MaxSpeechMode) -> Self {
        Self {
            channel,
            energy_threshold,
            silence_limit_sec: 0.70,
            partial_interval_sec: 1.2,
            adaptive: AdaptiveMaxSpeech::new(mode, 0.5, 6.5),
            device_name: String::new(),
            buffer: Vec::new(),
            chunk_rms_history: Vec::new(),
            pause_history_sec: Vec::new(),
            speaking: false,
            silence_samples: 0,
            soft_merge_silence_samples: 0,
            utterance_id: 1,
            last_partial_samples: 0,
            peak_hold_dbfs: -60.0,
        }
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Progressive & adaptive silence threshold (ported from LiveTranslate vad_processor.py):
    /// Longer speech buffers accept progressively shorter pauses for snappy low-latency cuts.
    fn effective_silence_limit(&self, buf_sec: f32) -> f32 {
        let base = if self.pause_history_sec.len() >= 4 {
            let mut sorted = self.pause_history_sec.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let p75 = sorted[((sorted.len() as f32 * 0.75) as usize).min(sorted.len() - 1)];
            (p75 * 1.2).clamp(0.32, 1.4)
        } else {
            self.silence_limit_sec
        };
        if buf_sec >= 6.0 {
            (base * 0.35).max(0.22)
        } else if buf_sec >= 3.0 {
            (base * 0.55).max(0.28)
        } else {
            base
        }
    }

    pub fn push_16k(&mut self, chunk: &[f32]) -> (AudioTelemetry, Option<CapturedSegment>) {
        let (rms, peak) = compute_rms_peak(chunk);
        let dbfs = rms_to_dbfs(rms);
        if dbfs >= self.peak_hold_dbfs {
            self.peak_hold_dbfs = dbfs;
        } else {
            self.peak_hold_dbfs = (self.peak_hold_dbfs - 0.6).max(dbfs);
        }

        let is_speech = rms >= self.energy_threshold;
        let mut emitted = None;

        if is_speech {
            if self.speaking && self.silence_samples > 0 {
                let pause_sec = self.silence_samples as f32 / TARGET_SAMPLE_RATE as f32;
                if pause_sec >= 0.12 {
                    self.pause_history_sec.push(pause_sec);
                    if self.pause_history_sec.len() > 16 {
                        self.pause_history_sec.remove(0);
                    }
                }
            }
            self.speaking = true;
            self.silence_samples = 0;
            self.soft_merge_silence_samples = 0;
            self.buffer.extend_from_slice(chunk);
            self.chunk_rms_history.push((self.buffer.len(), rms));
        } else if self.speaking {
            self.buffer.extend_from_slice(chunk);
            self.chunk_rms_history.push((self.buffer.len(), rms));
            self.silence_samples += chunk.len();
            let buf_sec = self.buffer.len() as f32 / TARGET_SAMPLE_RATE as f32;
            let silence_sec = self.silence_samples as f32 / TARGET_SAMPLE_RATE as f32;
            if silence_sec >= self.effective_silence_limit(buf_sec) {
                emitted = self.flush(false);
            }
        } else if !self.buffer.is_empty() {
            // Soft-merged short onset waiting for more speech: expire it after
            // long silence instead of gluing it to speech minutes later
            // (stretched timestamps / stuck cue in the 32-min stress test).
            self.soft_merge_silence_samples += chunk.len();
            if self.soft_merge_silence_samples as f32 / TARGET_SAMPLE_RATE as f32
                >= SOFT_MERGE_MAX_SILENCE_SEC
            {
                self.buffer.clear();
                self.chunk_rms_history.clear();
                self.soft_merge_silence_samples = 0;
                self.last_partial_samples = 0;
            }
        }

        let buf_sec = self.buffer.len() as f32 / TARGET_SAMPLE_RATE as f32;
        if emitted.is_none() && self.speaking && buf_sec >= self.adaptive.current_max_sec {
            emitted = self.flush_with_backtrack();
        }

        // Emit streaming partial snapshots during ongoing speech for live LocalAgreement-2
        if emitted.is_none() && self.speaking {
            let step_samples = (self.partial_interval_sec * TARGET_SAMPLE_RATE as f32) as usize;
            if self.buffer.len() >= self.last_partial_samples + step_samples {
                self.last_partial_samples = self.buffer.len();
                emitted = Some(CapturedSegment {
                    utterance_id: self.utterance_id,
                    partial: true,
                    channel: self.channel,
                    sample_rate: TARGET_SAMPLE_RATE,
                    samples: self.buffer.clone(),
                    duration_sec: buf_sec,
                });
            }
        }

        let telemetry = AudioTelemetry {
            channel: self.channel,
            rms,
            peak,
            dbfs,
            peak_dbfs: self.peak_hold_dbfs,
            speaking: self.speaking,
            buffer_sec: self.buffer.len() as f32 / TARGET_SAMPLE_RATE as f32,
            max_speech_sec: self.adaptive.current_max_sec,
            device_name: self.device_name.clone(),
        };
        (telemetry, emitted)
    }

    /// Backtrack split (ported from LiveTranslate): finds the lowest-energy valley in the last 2s
    /// so forced max-duration cuts happen between words, preserving the tail for the next sentence!
    fn flush_with_backtrack(&mut self) -> Option<CapturedSegment> {
        let total = self.buffer.len();
        let min_cut = (total / 2).max((self.adaptive.min_speech_sec * TARGET_SAMPLE_RATE as f32) as usize);
        let search_start = total.saturating_sub((2.0 * TARGET_SAMPLE_RATE as f32) as usize).max(min_cut);
        let best_cut = self
            .chunk_rms_history
            .iter()
            .filter(|(pos, _)| *pos >= search_start && *pos < total)
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map(|(pos, _)| *pos);

        if let Some(cut) = best_cut {
            if cut > min_cut && cut + 1600 < total {
                let tail = self.buffer.split_off(cut);
                let head = std::mem::replace(&mut self.buffer, tail);
                self.chunk_rms_history.clear();
                self.silence_samples = 0;
                self.last_partial_samples = 0;
                let dur = head.len() as f32 / TARGET_SAMPLE_RATE as f32;
                let uid = self.utterance_id;
                self.utterance_id = self.utterance_id.wrapping_add(1).max(1);
                self.adaptive.record_utterance(dur, true);
                return Some(CapturedSegment {
                    utterance_id: uid,
                    partial: false,
                    channel: self.channel,
                    sample_rate: TARGET_SAMPLE_RATE,
                    samples: head,
                    duration_sec: dur,
                });
            }
        }
        self.flush(true)
    }

    /// Flush whatever speech remains when capture stops, so the file tail
    /// is not lost. Shorter than the usual minimum is accepted here: the
    /// downstream hallucination filter decides, silence does not.
    pub fn flush_tail(&mut self) -> Option<CapturedSegment> {
        self.speaking = false;
        self.silence_samples = 0;
        self.soft_merge_silence_samples = 0;
        self.last_partial_samples = 0;
        let dur = self.buffer.len() as f32 / TARGET_SAMPLE_RATE as f32;
        let samples = std::mem::take(&mut self.buffer);
        self.chunk_rms_history.clear();
        if dur < TAIL_MIN_SPEECH_SEC {
            return None;
        }
        let uid = self.utterance_id;
        self.utterance_id = self.utterance_id.wrapping_add(1).max(1);
        self.adaptive.record_utterance(dur, true);
        Some(CapturedSegment {
            utterance_id: uid,
            partial: false,
            channel: self.channel,
            sample_rate: TARGET_SAMPLE_RATE,
            samples,
            duration_sec: dur,
        })
    }

    pub fn flush(&mut self, forced: bool) -> Option<CapturedSegment> {
        self.speaking = false;
        self.silence_samples = 0;
        self.last_partial_samples = 0;
        let dur = self.buffer.len() as f32 / TARGET_SAMPLE_RATE as f32;
        // Short-segment soft merge (LiveTranslate pattern): keep brief onset in buffer instead of discarding
        if !forced && dur < self.adaptive.min_speech_sec {
            if self.buffer.len() > TARGET_SAMPLE_RATE as usize {
                self.buffer.clear();
                self.chunk_rms_history.clear();
            }
            return None;
        }
        let samples = std::mem::take(&mut self.buffer);
        self.chunk_rms_history.clear();
        if dur < self.adaptive.min_speech_sec {
            return None;
        }
        let uid = self.utterance_id;
        self.utterance_id = self.utterance_id.wrapping_add(1).max(1);
        self.adaptive.record_utterance(dur, forced);
        Some(CapturedSegment {
            utterance_id: uid,
            partial: false,
            channel: self.channel,
            sample_rate: TARGET_SAMPLE_RATE,
            samples,
            duration_sec: dur,
        })
    }
}

/// Handle controlling an active background WASAPI capture thread cleanly.
pub struct CaptureSession {
    stop_flag: Arc<AtomicBool>,
    join: Option<std::thread::JoinHandle<()>>,
}

impl CaptureSession {
    pub fn start(
        device_name: Option<String>,
        channel: SpeakerChannel,
        energy_threshold: f32,
        vad_mode: MaxSpeechMode,
        telemetry_tx: broadcast::Sender<AudioTelemetry>,
        segment_tx: broadcast::Sender<CapturedSegment>,
    ) -> Result<Self, AudioError> {
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = stop_flag.clone();

        // Validate device existence synchronously so errors surface cleanly to HTTP API
        let host = cpal::default_host();
        let initial_dev = select_device(&host, channel, device_name.as_deref())?;
        let initial_dev_name = initial_dev.name().unwrap_or_else(|_| "Default Audio".into());
        let follow_default = device_name
            .as_deref()
            .map(|s| s.trim().is_empty() || s == "default")
            .unwrap_or(true);
        drop(initial_dev);

        let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

        let join = std::thread::Builder::new()
            .name(format!("seavoice-audio-{channel:?}"))
            .spawn(move || {
                let seg = Arc::new(std::sync::Mutex::new(SpeechSegmenter::new(
                    channel,
                    energy_threshold,
                    vad_mode,
                )));
                let last_cb_at = Arc::new(std::sync::Mutex::new(std::time::Instant::now()));
                let mut first_notify = Some(ready_tx);
                let mut current_dev_name = initial_dev_name;

                // Outer hot-swap loop: automatically reconnects WASAPI loopback if Windows default
                // output device changes (e.g., plugging in headphones or switching speakers mid-movie!)
                while !stop_clone.load(Ordering::Relaxed) {
                    let host = cpal::default_host();
                    let dev = match select_device(&host, channel, device_name.as_deref()) {
                        Ok(d) => d,
                        Err(e) => {
                            if let Some(tx) = first_notify.take() {
                                let _ = tx.send(Err(e.to_string()));
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(800));
                            continue;
                        }
                    };
                    current_dev_name = dev.name().unwrap_or_else(|_| current_dev_name.clone());
                    if let Ok(mut s) = seg.lock() {
                        s.device_name = current_dev_name.clone();
                    }
                    let cfg_res = match channel {
                        SpeakerChannel::Them => dev.default_output_config(),
                        SpeakerChannel::You => dev.default_input_config(),
                    };
                    let cfg = match cfg_res {
                        Ok(c) => c,
                        Err(e) => {
                            if let Some(tx) = first_notify.take() {
                                let _ = tx.send(Err(e.to_string()));
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(800));
                            continue;
                        }
                    };
                    let sample_format = cfg.sample_format();
                    let src_rate = cfg.sample_rate().0;
                    let channels = cfg.channels() as usize;
                    let stream_cfg: cpal::StreamConfig = cfg.into();

                    let seg_cb = seg.clone();
                    let last_cb_ref = last_cb_at.clone();
                    let tel_cb = telemetry_tx.clone();
                    let emit_cb = segment_tx.clone();
                    let stop_cb = stop_clone.clone();
                    let handle_f32 = move |samples: &[f32]| {
                        if stop_cb.load(Ordering::Relaxed) {
                            return;
                        }
                        if let Ok(mut t) = last_cb_ref.lock() {
                            *t = std::time::Instant::now();
                        }
                        let pcm16k = downmix_and_resample_16k(samples, channels, src_rate);
                        if let Ok(mut s) = seg_cb.lock() {
                            let (tel, maybe_seg) = s.push_16k(&pcm16k);
                            let _ = tel_cb.send(tel);
                            if let Some(captured) = maybe_seg {
                                let _ = emit_cb.send(captured);
                            }
                        }
                    };
                    let stream_res = match sample_format {
                        cpal::SampleFormat::F32 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[f32], _: &cpal::InputCallbackInfo| handle_f32(data),
                            |err| tracing::warn!("WASAPI stream callback error: {err}"),
                            None,
                        ),
                        cpal::SampleFormat::I16 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> = data.iter().map(|&s| s as f32 / 32768.0).collect();
                                handle_f32(&converted);
                            },
                            |err| tracing::warn!("WASAPI stream callback error: {err}"),
                            None,
                        ),
                        cpal::SampleFormat::U16 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[u16], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> =
                                    data.iter().map(|&s| (s as f32 - 32768.0) / 32768.0).collect();
                                handle_f32(&converted);
                            },
                            |err| tracing::warn!("WASAPI stream callback error: {err}"),
                            None,
                        ),
                        other => {
                            if let Some(tx) = first_notify.take() {
                                let _ = tx.send(Err(format!("Unsupported WASAPI sample format: {other:?}")));
                            }
                            return;
                        }
                    };

                    match stream_res {
                        Ok(stream) => {
                            if let Err(e) = stream.play() {
                                if let Some(tx) = first_notify.take() {
                                    let _ = tx.send(Err(format!("Failed to start WASAPI stream: {e}")));
                                    return;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(800));
                                continue;
                            }
                            if let Some(tx) = first_notify.take() {
                                let _ = tx.send(Ok(()));
                            }
                            let mut last_dev_check = std::time::Instant::now();
                            // Watchdog loop:
                            // 1. Flush any in-progress utterance after 650ms of WASAPI digital silence
                            // 2. Check every 2s for Windows default audio device hot-swap!
                            while !stop_clone.load(Ordering::Relaxed) {
                                std::thread::sleep(std::time::Duration::from_millis(50));
                                let idle_ms = last_cb_at
                                    .lock()
                                    .map(|t| t.elapsed().as_millis())
                                    .unwrap_or(0);
                                if idle_ms >= 650 {
                                    if let Ok(mut s) = seg.lock() {
                                        if s.is_speaking() {
                                            if let Some(captured) = s.flush(false) {
                                                let _ = segment_tx.send(captured);
                                            }
                                            let _ = telemetry_tx.send(AudioTelemetry {
                                                channel,
                                                rms: 0.0,
                                                peak: 0.0,
                                                dbfs: -60.0,
                                                peak_dbfs: -60.0,
                                                speaking: false,
                                                buffer_sec: 0.0,
                                                max_speech_sec: s.adaptive.current_max_sec,
                                                device_name: s.device_name.clone(),
                                            });
                                        }
                                    }
                                }
                                if follow_default && last_dev_check.elapsed().as_secs() >= 2 {
                                    last_dev_check = std::time::Instant::now();
                                    let fresh_host = cpal::default_host();
                                    let fresh_name = match channel {
                                        SpeakerChannel::Them => fresh_host
                                            .default_output_device()
                                            .and_then(|d| d.name().ok()),
                                        SpeakerChannel::You => fresh_host
                                            .default_input_device()
                                            .and_then(|d| d.name().ok()),
                                    };
                                    if let Some(fnm) = fresh_name {
                                        if fnm != current_dev_name {
                                            tracing::info!(
                                                "Audio device hot-swapped: '{}' -> '{}'",
                                                current_dev_name,
                                                fnm
                                            );
                                            break; // Drop stream & rebind seamlessly!
                                        }
                                    }
                                }
                            }
                            drop(stream);
                            if stop_clone.load(Ordering::Relaxed) {
                                if let Ok(mut s) = seg.lock() {
                                    if let Some(captured) = s.flush_tail() {
                                        let _ = segment_tx.send(captured);
                                    }
                                }
                            }
                        }
                        Err(e) => {
                            if let Some(tx) = first_notify.take() {
                                let _ = tx.send(Err(format!("Failed to build WASAPI loopback stream: {e}")));
                                return;
                            }
                            std::thread::sleep(std::time::Duration::from_millis(800));
                        }
                    }
                }
            })
            .expect("spawn audio thread");

        match ready_rx.recv_timeout(std::time::Duration::from_secs(3)) {
            Ok(Ok(())) => {}
            Ok(Err(msg)) => {
                stop_flag.store(true, Ordering::SeqCst);
                let _ = join.join();
                return Err(AudioError::DeviceNotFound(msg));
            }
            Err(_) => {}
        }

        Ok(Self {
            stop_flag,
            join: Some(join),
        })
    }

    pub fn stop(&mut self) {
        self.stop_flag.store(true, Ordering::SeqCst);
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for CaptureSession {
    fn drop(&mut self) {
        self.stop();
    }
}

fn select_device(
    host: &cpal::Host,
    channel: SpeakerChannel,
    requested: Option<&str>,
) -> Result<cpal::Device, AudioError> {
    if let Some(req) = requested.filter(|s| !s.trim().is_empty() && *s != "default") {
        let needle = req.to_lowercase();
        match channel {
            SpeakerChannel::Them => {
                if let Ok(devs) = host.output_devices() {
                    for d in devs {
                        if d.name().map(|n| n.to_lowercase().contains(&needle)).unwrap_or(false) {
                            return Ok(d);
                        }
                    }
                }
            }
            SpeakerChannel::You => {
                if let Ok(devs) = host.input_devices() {
                    for d in devs {
                        if d.name().map(|n| n.to_lowercase().contains(&needle)).unwrap_or(false) {
                            return Ok(d);
                        }
                    }
                }
            }
        }
    }
    match channel {
        SpeakerChannel::Them => host
            .default_output_device()
            .ok_or_else(|| AudioError::DeviceNotFound("default output loopback".into())),
        SpeakerChannel::You => host
            .default_input_device()
            .ok_or_else(|| AudioError::DeviceNotFound("default microphone".into())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resamples_48k_stereo_to_16k_mono_cleanly() {
        // 48000 Hz stereo for 100ms = 4800 frames * 2 channels
        let stereo = vec![0.5f32; 4800 * 2];
        let mono16k = downmix_and_resample_16k(&stereo, 2, 48_000);
        assert_eq!(mono16k.len(), 1600);
        assert!((mono16k[0] - 0.5).abs() < 1e-4);
    }

    #[test]
    fn speech_segmenter_emits_after_silence_and_respects_adaptive_cap() {
        let mut seg = SpeechSegmenter::new(SpeakerChannel::Them, 0.05, MaxSpeechMode::Auto);
        let speech_chunk = vec![0.25f32; 1600]; // 100ms loud
        let quiet_chunk = vec![0.001f32; 1600]; // 100ms silent

        for _ in 0..10 {
            let (tel, out) = seg.push_16k(&speech_chunk);
            assert!(tel.speaking);
            assert!(out.is_none());
        }
        let mut emitted = None;
        for _ in 0..10 {
            let (_, out) = seg.push_16k(&quiet_chunk);
            if out.is_some() {
                emitted = out;
                break;
            }
        }
        let cap = emitted.expect("should emit speech segment after silence");
        assert_eq!(cap.channel, SpeakerChannel::Them);
        assert!(cap.duration_sec >= 1.0);
    }

    #[test]
    fn soft_merged_onset_expires_after_long_silence() {
        let mut seg = SpeechSegmenter::new(SpeakerChannel::Them, 0.05, MaxSpeechMode::Auto);
        let speech_chunk = vec![0.25f32; 1600]; // 100ms loud
        let quiet_chunk = vec![0.001f32; 1600]; // 100ms silent
        // Brief onset below min_speech_sec: soft-merged, nothing emitted.
        for _ in 0..3 {
            let (_, out) = seg.push_16k(&speech_chunk);
            assert!(out.is_none());
        }
        // Long silence must expire the onset, not keep it for later speech.
        for _ in 0..40 {
            let (_, out) = seg.push_16k(&quiet_chunk);
            assert!(out.is_none());
        }
        assert!(!seg.is_speaking());
        // Fresh speech starts a clean segment (duration excludes the onset).
        let mut emitted = None;
        for _ in 0..10 {
            let (_, out) = seg.push_16k(&speech_chunk);
            if out.is_some() {
                emitted = out;
            }
        }
        for _ in 0..10 {
            let (_, out) = seg.push_16k(&quiet_chunk);
            if out.is_some() {
                emitted = out;
                break;
            }
        }
        let cap = emitted.expect("fresh speech should emit after silence");
        assert!(cap.duration_sec < 1.6, "stale onset leaked: {}", cap.duration_sec);
    }

    #[test]
    fn flush_tail_emits_remaining_speech_on_stop() {
        let mut seg = SpeechSegmenter::new(SpeakerChannel::Them, 0.05, MaxSpeechMode::Auto);
        let speech_chunk = vec![0.25f32; 1600]; // 100ms loud
        for _ in 0..4 {
            let (_, out) = seg.push_16k(&speech_chunk);
            assert!(out.is_none());
        }
        let tail = seg.flush_tail().expect("tail speech must not be lost");
        assert!(!tail.partial);
        assert!(tail.duration_sec >= TAIL_MIN_SPEECH_SEC);
        assert!(seg.flush_tail().is_none());
    }

    #[test]
    fn lists_system_audio_devices_without_panicking() {
        let devs = list_audio_devices();
        // On a Windows desktop there are usually >= 1 devices; in headless CI 0 is also valid
        for d in &devs {
            assert!(!d.name.is_empty());
        }
    }
}
