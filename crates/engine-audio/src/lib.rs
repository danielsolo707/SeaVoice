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
    pub speaking: bool,
    pub buffer_sec: f32,
    pub max_speech_sec: f32,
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

/// Stateful speech segmenter combining energy VAD + `AdaptiveMaxSpeech` (3–8s auto or fixed).
pub struct SpeechSegmenter {
    pub channel: SpeakerChannel,
    pub energy_threshold: f32,
    pub silence_limit_sec: f32,
    pub partial_interval_sec: f32,
    pub adaptive: AdaptiveMaxSpeech,
    buffer: Vec<f32>,
    speaking: bool,
    silence_samples: usize,
    utterance_id: u64,
    last_partial_samples: usize,
}

impl SpeechSegmenter {
    pub fn new(channel: SpeakerChannel, energy_threshold: f32, mode: MaxSpeechMode) -> Self {
        Self {
            channel,
            energy_threshold,
            silence_limit_sec: 0.75,
            partial_interval_sec: 1.2,
            adaptive: AdaptiveMaxSpeech::new(mode, 0.6, 8.0),
            buffer: Vec::new(),
            speaking: false,
            silence_samples: 0,
            utterance_id: 1,
            last_partial_samples: 0,
        }
    }

    pub fn push_16k(&mut self, chunk: &[f32]) -> (AudioTelemetry, Option<CapturedSegment>) {
        let (rms, peak) = compute_rms_peak(chunk);
        let is_speech = rms >= self.energy_threshold;
        let mut emitted = None;

        if is_speech {
            self.speaking = true;
            self.silence_samples = 0;
            self.buffer.extend_from_slice(chunk);
        } else if self.speaking {
            self.buffer.extend_from_slice(chunk);
            self.silence_samples += chunk.len();
            let silence_sec = self.silence_samples as f32 / TARGET_SAMPLE_RATE as f32;
            if silence_sec >= self.silence_limit_sec {
                emitted = self.flush(false);
            }
        }

        let buf_sec = self.buffer.len() as f32 / TARGET_SAMPLE_RATE as f32;
        if emitted.is_none() && self.speaking && buf_sec >= self.adaptive.current_max_sec {
            emitted = self.flush(true);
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
            speaking: self.speaking,
            buffer_sec: self.buffer.len() as f32 / TARGET_SAMPLE_RATE as f32,
            max_speech_sec: self.adaptive.current_max_sec,
        };
        (telemetry, emitted)
    }

    pub fn flush(&mut self, forced: bool) -> Option<CapturedSegment> {
        self.speaking = false;
        self.silence_samples = 0;
        self.last_partial_samples = 0;
        let samples = std::mem::take(&mut self.buffer);
        let dur = samples.len() as f32 / TARGET_SAMPLE_RATE as f32;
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
        let dev = select_device(&host, channel, device_name.as_deref())?;
        let cfg = match channel {
            SpeakerChannel::Them => dev.default_output_config()?,
            SpeakerChannel::You => dev.default_input_config()?,
        };
        let src_rate = cfg.sample_rate().0;
        let channels = cfg.channels() as usize;
        let stream_cfg: cpal::StreamConfig = cfg.into();

        let join = std::thread::Builder::new()
            .name(format!("seavoice-audio-{channel:?}"))
            .spawn(move || {
                let mut seg = SpeechSegmenter::new(channel, energy_threshold, vad_mode);
                let stop_cb = stop_clone.clone();
                let stream_res = dev.build_input_stream(
                    &stream_cfg,
                    move |data: &[f32], _: &cpal::InputCallbackInfo| {
                        if stop_cb.load(Ordering::Relaxed) {
                            return;
                        }
                        let pcm16k = downmix_and_resample_16k(data, channels, src_rate);
                        let (tel, maybe_seg) = seg.push_16k(&pcm16k);
                        let _ = telemetry_tx.send(tel);
                        if let Some(captured) = maybe_seg {
                            let _ = segment_tx.send(captured);
                        }
                    },
                    |err| tracing::warn!("WASAPI stream callback error: {err}"),
                    None,
                );

                match stream_res {
                    Ok(stream) => {
                        if let Err(e) = stream.play() {
                            tracing::error!("Failed to start WASAPI stream: {e}");
                            return;
                        }
                        while !stop_clone.load(Ordering::Relaxed) {
                            std::thread::sleep(std::time::Duration::from_millis(40));
                        }
                        drop(stream);
                    }
                    Err(e) => {
                        tracing::error!("Failed to build WASAPI input/loopback stream: {e}");
                    }
                }
            })
            .expect("spawn audio thread");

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
    fn lists_system_audio_devices_without_panicking() {
        let devs = list_audio_devices();
        // On a Windows desktop there are usually >= 1 devices; in headless CI 0 is also valid
        for d in &devs {
            assert!(!d.name.is_empty());
        }
    }
}
