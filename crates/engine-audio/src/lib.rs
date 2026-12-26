//! Real Windows WASAPI Dual-Channel Audio Capture Engine (`cpal`):
//! - Enumerates real system output devices (WASAPI Loopback "Them") & microphones ("You")
//! - Live linear resampling to 16kHz mono float32
//! - Real-time RMS / Peak / VAD telemetry broadcast + AdaptiveMaxSpeech utterance segmentation

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use engine_core::{AdaptiveMaxSpeech, MaxSpeechMode, SpeakerChannel};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex, OnceLock,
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

/// Precomputed polyphase Blackman-windowed sinc filter bank for fast anti-aliasing
/// downsampling to 16 kHz without calling `sin()`/`cos()` inside the real-time audio callback.
struct DownsampleKernel {
    half_taps: usize,
    phases: usize,
    /// Flattened `[phases][2 * half_taps + 1]` normalized FIR weights.
    table: Vec<f32>,
}

impl DownsampleKernel {
    fn build(src_rate: u32) -> Self {
        let ratio = src_rate as f64 / TARGET_SAMPLE_RATE as f64;
        // Cutoff slightly below output Nyquist (7.0 kHz for 16 kHz output).
        let fc = 0.43 / ratio;
        let half_taps = (12.0 * ratio).ceil().clamp(16.0, 48.0) as usize;
        let width = 2 * half_taps + 1;
        // Exact integer ratios (48k->16k, 32k->16k, 96k->16k) only need phase 0!
        let is_exact_int = src_rate % TARGET_SAMPLE_RATE == 0;
        let phases = if is_exact_int { 1 } else { 64 };
        let pi = std::f64::consts::PI;
        let two_pi = 2.0 * pi;
        let inv_half = 1.0 / half_taps as f64;

        let mut table = vec![0.0f32; phases * width];
        for p in 0..phases {
            let frac = p as f64 / phases as f64;
            let mut w_sum = 0.0f64;
            let row = &mut table[p * width..(p + 1) * width];
            for idx in 0..width {
                let k = idx as isize - half_taps as isize;
                let d = k as f64 - frac;
                let w = if d.abs() > half_taps as f64 {
                    0.0
                } else {
                    let x = two_pi * fc * d;
                    let sinc = if x.abs() < 1e-8 { 1.0 } else { x.sin() / x };
                    let u = 0.5 * (d * inv_half + 1.0);
                    let win = 0.42 - 0.5 * (two_pi * u).cos() + 0.08 * (2.0 * two_pi * u).cos();
                    sinc * win
                };
                row[idx] = w as f32;
                w_sum += w;
            }
            if w_sum > 1e-12 {
                let inv = (1.0 / w_sum) as f32;
                for w in row.iter_mut() {
                    *w *= inv;
                }
            }
        }
        Self {
            half_taps,
            phases,
            table,
        }
    }
}

fn cached_downsample_kernel(src_rate: u32) -> Arc<DownsampleKernel> {
    if src_rate == 48_000 {
        static K48: OnceLock<Arc<DownsampleKernel>> = OnceLock::new();
        return K48
            .get_or_init(|| Arc::new(DownsampleKernel::build(48_000)))
            .clone();
    }
    if src_rate == 44_100 {
        static K44: OnceLock<Arc<DownsampleKernel>> = OnceLock::new();
        return K44
            .get_or_init(|| Arc::new(DownsampleKernel::build(44_100)))
            .clone();
    }
    static CACHE: OnceLock<Mutex<HashMap<u32, Arc<DownsampleKernel>>>> = OnceLock::new();
    let map = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut g = map.lock().unwrap_or_else(|e| e.into_inner());
    g.entry(src_rate)
        .or_insert_with(|| Arc::new(DownsampleKernel::build(src_rate)))
        .clone()
}

/// Downmix interleaved PCM to mono and resample to 16kHz.
/// Uses a cached polyphase Blackman-windowed sinc anti-aliasing low-pass filter when downsampling
/// so high-frequency energy (e.g. >8 kHz on 48 kHz media) does not alias into speech while keeping
/// zero trig overhead on the real-time OS audio thread.
pub fn downmix_and_resample_16k(interleaved: &[f32], channels: usize, src_rate: u32) -> Vec<f32> {
    if interleaved.is_empty() || channels == 0 || src_rate == 0 {
        return Vec::new();
    }
    let frames = interleaved.len() / channels;
    let mut mono = Vec::with_capacity(frames);
    if channels == 1 {
        mono.extend_from_slice(&interleaved[..frames]);
    } else if channels == 2 {
        for f in 0..frames {
            mono.push(0.5 * (interleaved[f * 2] + interleaved[f * 2 + 1]));
        }
    } else {
        let inv_ch = 1.0 / channels as f32;
        for f in 0..frames {
            let mut sum = 0.0f32;
            for c in 0..channels {
                sum += interleaved[f * channels + c];
            }
            mono.push(sum * inv_ch);
        }
    }
    if src_rate == TARGET_SAMPLE_RATE || mono.is_empty() {
        return mono;
    }
    let ratio = src_rate as f64 / TARGET_SAMPLE_RATE as f64;
    let out_len = ((mono.len() as f64) / ratio).floor() as usize;
    let mut resampled = Vec::with_capacity(out_len);
    if src_rate < TARGET_SAMPLE_RATE {
        for i in 0..out_len {
            let pos = i as f64 * ratio;
            let idx = pos as usize;
            let frac = (pos - idx as f64) as f32;
            let a = mono[idx];
            let b = mono.get(idx + 1).copied().unwrap_or(a);
            resampled.push(a + (b - a) * frac);
        }
        return resampled;
    }

    let kernel = cached_downsample_kernel(src_rate);
    let half = kernel.half_taps as isize;
    let width = 2 * kernel.half_taps + 1;
    let max_idx = (mono.len() - 1) as isize;

    if kernel.phases == 1 {
        let step = (src_rate / TARGET_SAMPLE_RATE) as usize;
        let weights = &kernel.table[..width];
        for i in 0..out_len {
            let base = (i * step) as isize;
            let mut acc = 0.0f32;
            if base >= half && base + half <= max_idx {
                let start = (base - half) as usize;
                let slice = &mono[start..start + width];
                for (&s, &w) in slice.iter().zip(weights.iter()) {
                    acc += s * w;
                }
            } else {
                for (j, &w) in weights.iter().enumerate() {
                    let s_idx = (base + j as isize - half).clamp(0, max_idx) as usize;
                    acc += mono[s_idx] * w;
                }
            }
            resampled.push(acc);
        }
        return resampled;
    }

    let phases_f = kernel.phases as f64;
    for i in 0..out_len {
        let center = i as f64 * ratio;
        let base = center.floor() as isize;
        let frac = center - base as f64;
        let phase = ((frac * phases_f).round() as usize).min(kernel.phases - 1);
        let weights = &kernel.table[phase * width..(phase + 1) * width];
        let mut acc = 0.0f32;
        if base >= half && base + half <= max_idx {
            let start = (base - half) as usize;
            let slice = &mono[start..start + width];
            for (&s, &w) in slice.iter().zip(weights.iter()) {
                acc += s * w;
            }
        } else {
            for (j, &w) in weights.iter().enumerate() {
                let s_idx = (base + j as isize - half).clamp(0, max_idx) as usize;
                acc += mono[s_idx] * w;
            }
        }
        resampled.push(acc);
    }
    resampled
}

/// Gently normalize quiet laptop microphone speech segments to a clean ASR level
/// without amplifying room hiss/silence or clipping peaks.
pub fn normalize_mic_segment(samples: &mut [f32]) {
    if samples.is_empty() {
        return;
    }
    let (rms, peak) = compute_rms_peak(samples);
    // Ignore near-silence or very low hiss so we never turn room noise into speech.
    if peak < 0.012 || rms < 0.0015 || rms >= 0.085 {
        return;
    }
    let desired_gain = (0.09 / rms).min(6.0);
    let safe_gain = desired_gain.min(0.90 / peak);
    if safe_gain <= 1.05 {
        return;
    }
    for s in samples.iter_mut() {
        *s = (*s * safe_gain).clamp(-0.98, 0.98);
    }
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
/// Trailing silence kept at the end of a finalized segment as ASR post-roll pad.
pub const TRAILING_SILENCE_PAD_SEC: f32 = 0.15;
/// Safe default RMS energy threshold when caller passes NaN/non-finite/non-positive values.
pub const DEFAULT_ENERGY_THRESHOLD: f32 = 0.03;

/// Sanitize caller-supplied RMS threshold so NaN never deafens VAD and 0.0 never triggers on digital silence.
pub fn sanitize_energy_threshold(raw: f32) -> f32 {
    if !raw.is_finite() || raw <= 0.0 {
        DEFAULT_ENERGY_THRESHOLD
    } else {
        raw.clamp(0.001, 0.95)
    }
}

/// Optional pluggable neural/spectral VAD callback for worker/offline callers.
/// Never attach a blocking mutex/inference callback directly to the OS real-time `cpal` callback.
pub type VadGate = Arc<dyn Fn(&[f32]) -> bool + Send + Sync>;

/// Stateful speech segmenter combining energy VAD + LiveTranslate's Progressive Silence,
/// Adaptive Silence (P75), Backtrack Valley Split, and Short-Segment Soft-Merge.
pub struct SpeechSegmenter {
    pub channel: SpeakerChannel,
    pub energy_threshold: f32,
    pub silence_limit_sec: f32,
    pub partial_interval_sec: f32,
    pub adaptive: AdaptiveMaxSpeech,
    pub device_name: String,
    vad_gate: Option<VadGate>,
    buffer: Vec<f32>,
    recent_rms_window: Vec<(usize, f32)>,
    recent_rms_samples: usize,
    noise_floor: f32,
    pause_history_sec: Vec<f32>,
    speaking: bool,
    /// Actual voiced samples accumulated in `buffer` (excludes trailing silence padding).
    speech_samples: usize,
    silence_samples: usize,
    /// Silence accumulated while a soft-merged short onset waits in buffer.
    soft_merge_silence_samples: usize,
    utterance_id: u64,
    last_partial_samples: usize,
    peak_hold_dbfs: f32,
}

static NEXT_UTTERANCE_ID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

fn next_utterance_id() -> u64 {
    NEXT_UTTERANCE_ID.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

impl SpeechSegmenter {
    pub fn new(channel: SpeakerChannel, energy_threshold: f32, mode: MaxSpeechMode) -> Self {
        Self {
            channel,
            energy_threshold: sanitize_energy_threshold(energy_threshold),
            silence_limit_sec: 0.70,
            partial_interval_sec: 1.2,
            adaptive: AdaptiveMaxSpeech::new(mode, 0.5, 6.5),
            device_name: String::new(),
            vad_gate: None,
            buffer: Vec::new(),
            recent_rms_window: Vec::with_capacity(64),
            recent_rms_samples: 0,
            noise_floor: 0.0,
            pause_history_sec: Vec::new(),
            speaking: false,
            speech_samples: 0,
            silence_samples: 0,
            soft_merge_silence_samples: 0,
            utterance_id: next_utterance_id(),
            last_partial_samples: 0,
            peak_hold_dbfs: -60.0,
        }
    }

    /// Track ambient hiss/room noise using the 10th percentile over the last ~6 seconds,
    /// updating only when the window exhibits real speech/pause dynamic range (`p10 < p75 * 0.45`).
    /// Never lets loud nonstop speech raise the floor above `0.03`.
    fn update_noise_floor(&mut self, chunk_len: usize, rms: f32) {
        if !rms.is_finite() || chunk_len == 0 {
            return;
        }
        self.recent_rms_window.push((chunk_len, rms));
        self.recent_rms_samples += chunk_len;
        let max_win_samples = (TARGET_SAMPLE_RATE as usize) * 6;
        while self.recent_rms_samples > max_win_samples && self.recent_rms_window.len() > 1 {
            let (len, _) = self.recent_rms_window.remove(0);
            self.recent_rms_samples = self.recent_rms_samples.saturating_sub(len);
        }
        if self.recent_rms_samples < TARGET_SAMPLE_RATE as usize {
            return;
        }
        let mut vals: Vec<f32> = self.recent_rms_window.iter().map(|&(_, r)| r).collect();
        vals.sort_by(|a, b| a.total_cmp(b));
        let p10 = vals[((vals.len() - 1) as f32 * 0.10) as usize];
        let p75 = vals[((vals.len() - 1) as f32 * 0.75) as usize];
        if p10 < p75 * 0.45 {
            self.noise_floor = p10.clamp(0.0, 0.03);
        }
    }

    fn effective_energy_threshold(&self) -> f32 {
        self.energy_threshold.max(self.noise_floor * 1.40)
    }

    /// Attach an optional secondary speech predicate (e.g., Silero VAD on a non-realtime worker).
    pub fn set_vad_gate(&mut self, gate: Option<VadGate>) {
        self.vad_gate = gate;
    }

    /// Tune silence cut and live partial cadence safely within real-time bounds.
    pub fn set_timing_profile(&mut self, silence_limit_sec: f32, partial_interval_sec: f32) {
        if silence_limit_sec.is_finite() {
            self.silence_limit_sec = silence_limit_sec.clamp(0.30, 1.80);
        }
        if partial_interval_sec.is_finite() {
            self.partial_interval_sec = partial_interval_sec.clamp(0.45, 3.00);
        }
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Progressive & adaptive silence threshold:
    /// Longer speech buffers accept moderately shorter pauses without clipping plosive/breath dips.
    fn effective_silence_limit(&self, buf_sec: f32) -> f32 {
        let base = if self.pause_history_sec.len() >= 4 {
            let mut sorted = self.pause_history_sec.clone();
            sorted.sort_by(|a, b| a.total_cmp(b));
            let p75 = sorted[((sorted.len() as f32 * 0.75) as usize).min(sorted.len() - 1)];
            (p75 * 1.25).clamp(0.45, 1.4)
        } else {
            self.silence_limit_sec
        };
        if buf_sec >= 7.5 {
            (base * 0.55).max(0.35)
        } else if buf_sec >= 5.0 {
            (base * 0.72).max(0.42)
        } else {
            base
        }
    }

    pub fn push_16k(&mut self, chunk: &[f32]) -> (AudioTelemetry, Option<CapturedSegment>) {
        let (rms, peak) = compute_rms_peak(chunk);
        self.update_noise_floor(chunk.len(), rms);
        let dbfs = rms_to_dbfs(rms);
        if dbfs >= self.peak_hold_dbfs {
            self.peak_hold_dbfs = dbfs;
        } else {
            self.peak_hold_dbfs = (self.peak_hold_dbfs - 0.6).max(dbfs);
        }

        let energy_speech = rms >= self.effective_energy_threshold();
        let is_speech = energy_speech
            && self
                .vad_gate
                .as_ref()
                .map(|gate| gate(chunk))
                .unwrap_or(true);
        let mut emitted = None;

        if is_speech {
            if self.speaking && self.silence_samples > 0 {
                let pause_sec = self.silence_samples as f32 / TARGET_SAMPLE_RATE as f32;
                // Ignore sub-250ms intra-word plosive/breath dips so adaptive silence never shrinks too far.
                if pause_sec >= 0.25 {
                    self.pause_history_sec.push(pause_sec);
                    if self.pause_history_sec.len() > 16 {
                        self.pause_history_sec.remove(0);
                    }
                }
            }
            self.speaking = true;
            self.silence_samples = 0;
            self.soft_merge_silence_samples = 0;
            self.speech_samples += chunk.len();
            self.buffer.extend_from_slice(chunk);
        } else if self.speaking {
            self.buffer.extend_from_slice(chunk);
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
                self.speech_samples = 0;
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

    /// Backtrack split: two-stage acoustic boundary search directly on raw PCM so forced
    /// max-duration cuts never slice inside a short plosive/consonant closure (`/t/`, `/k/`, `/p/`).
    /// 1) Prefer the rightmost genuine pause (>= 140ms at or below quiet threshold) inside
    ///    `[1.5s, total - 0.1s]` — bridges right over 40–80ms intra-word dips.
    /// 2) If speech is truly nonstop with no >= 140ms pause, fall back to the quietest 80ms
    ///    valley in the trailing half.
    fn flush_with_backtrack(&mut self) -> Option<CapturedSegment> {
        let total = self.buffer.len();
        let sr = TARGET_SAMPLE_RATE as usize;
        let search_end = total.saturating_sub(sr / 10); // keep 100ms tail margin
        let min_pause_cut = ((sr * 3) / 2)
            .min(total / 2)
            .max((self.adaptive.min_speech_sec * TARGET_SAMPLE_RATE as f32) as usize);
        let pause_win = (sr * 140) / 1000; // 140ms (bridges plosive closures)
        let step = (sr * 10) / 1000; // 10ms (160 samples)
        let quiet_thresh = self.effective_energy_threshold() * 1.15;

        let mut best_cut: Option<usize> = None;

        // Stage 1: rightmost contiguous run >= 140ms with chunk-level RMS <= quiet_thresh
        if search_end > min_pause_cut + pause_win {
            let mut run_start: Option<usize> = None;
            let mut best_run: Option<(usize, usize)> = None;
            let mut pos = min_pause_cut;
            while pos + step <= search_end {
                let mut sum_sq = 0.0f32;
                for &s in &self.buffer[pos..pos + step] {
                    sum_sq += s * s;
                }
                let rms = (sum_sq / step as f32).sqrt();
                if rms <= quiet_thresh {
                    run_start.get_or_insert(pos);
                } else if let Some(rs) = run_start.take() {
                    if pos - rs >= pause_win {
                        best_run = Some((rs, pos));
                    }
                }
                pos += step;
            }
            if let Some(rs) = run_start {
                if search_end - rs >= pause_win {
                    best_run = Some((rs, search_end));
                }
            }
            if let Some((rs, re)) = best_run {
                best_cut = Some((rs + re) / 2);
            }
        }

        // Stage 2: fallback to quietest 80ms valley in trailing half (nonstop fast speech)
        let fallback_min = (total / 2).max((self.adaptive.min_speech_sec * TARGET_SAMPLE_RATE as f32) as usize);
        if best_cut.is_none() {
            let search_start = total.saturating_sub(3 * sr).max(fallback_min);
            let win = (sr * 80) / 1000; // 80ms (1280 samples)
            let mut best_energy = f32::INFINITY;
            if search_end > search_start + win {
                let mut pos = search_start;
                while pos + win <= search_end {
                    let mut sum_sq = 0.0f32;
                    for &s in &self.buffer[pos..pos + win] {
                        sum_sq += s * s;
                    }
                    if sum_sq < best_energy {
                        best_energy = sum_sq;
                        best_cut = Some(pos + win / 2);
                    }
                    pos += step;
                }
            }
        }

        if let Some(cut) = best_cut {
            if cut >= min_pause_cut && cut + 1600 < total {
                let tail = self.buffer.split_off(cut);
                let head = std::mem::replace(&mut self.buffer, tail);
                self.speech_samples = self.buffer.len();
                self.silence_samples = 0;
                self.soft_merge_silence_samples = 0;
                self.last_partial_samples = 0;
                let dur = head.len() as f32 / TARGET_SAMPLE_RATE as f32;
                let uid = self.utterance_id;
                self.utterance_id = next_utterance_id();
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
        let speech_dur = self.speech_samples as f32 / TARGET_SAMPLE_RATE as f32;
        self.speech_samples = 0;
        let dur = self.buffer.len() as f32 / TARGET_SAMPLE_RATE as f32;
        let samples = std::mem::take(&mut self.buffer);
        if speech_dur < TAIL_MIN_SPEECH_SEC {
            return None;
        }
        let uid = self.utterance_id;
        self.utterance_id = next_utterance_id();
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
        let trailing_silence = self.silence_samples;
        let speech_dur = self.speech_samples as f32 / TARGET_SAMPLE_RATE as f32;
        self.speaking = false;
        self.silence_samples = 0;
        self.last_partial_samples = 0;
        // Short-segment soft merge (LiveTranslate pattern): judge against ACTUAL voiced
        // duration (not trailing silence padding), keep the voiced onset in buffer, and
        // preserve elapsed silence so it expires cleanly after SOFT_MERGE_MAX_SILENCE_SEC.
        if !forced && speech_dur < self.adaptive.min_speech_sec {
            let voiced_len = self.buffer.len().saturating_sub(trailing_silence);
            self.buffer.truncate(voiced_len);
            self.soft_merge_silence_samples = trailing_silence;
            if self.buffer.len() > TARGET_SAMPLE_RATE as usize {
                self.buffer.clear();
                self.speech_samples = 0;
                self.soft_merge_silence_samples = 0;
            }
            return None;
        }
        let mut samples = std::mem::take(&mut self.buffer);
        self.speech_samples = 0;
        self.soft_merge_silence_samples = 0;
        if !forced && trailing_silence > 0 {
            let pad = (TRAILING_SILENCE_PAD_SEC * TARGET_SAMPLE_RATE as f32) as usize;
            if trailing_silence > pad {
                let keep = samples.len().saturating_sub(trailing_silence - pad);
                samples.truncate(keep);
            }
        }
        let dur = samples.len() as f32 / TARGET_SAMPLE_RATE as f32;
        if speech_dur < self.adaptive.min_speech_sec {
            return None;
        }
        let uid = self.utterance_id;
        self.utterance_id = next_utterance_id();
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
/// Supports instant (<1ms) Pause/Resume without tearing down the OS audio stream,
/// panic-isolated callbacks, and bounded non-blocking shutdown.
pub struct CaptureSession {
    stop_flag: Arc<AtomicBool>,
    paused_flag: Arc<AtomicBool>,
    flush_flag: Arc<AtomicBool>,
    alive_flag: Arc<AtomicBool>,
    last_cb_epoch_ms: Arc<std::sync::atomic::AtomicU64>,
    callback_errors: Arc<std::sync::atomic::AtomicU64>,
    join: Option<std::thread::JoinHandle<()>>,
}

fn now_epoch_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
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
        let paused_flag = Arc::new(AtomicBool::new(false));
        let flush_flag = Arc::new(AtomicBool::new(false));
        let alive_flag = Arc::new(AtomicBool::new(true));
        let last_cb_epoch_ms = Arc::new(std::sync::atomic::AtomicU64::new(now_epoch_ms()));
        let callback_errors = Arc::new(std::sync::atomic::AtomicU64::new(0));

        let stop_clone = stop_flag.clone();
        let paused_clone = paused_flag.clone();
        let flush_clone = flush_flag.clone();
        let alive_clone = alive_flag.clone();
        let last_cb_ms_clone = last_cb_epoch_ms.clone();
        let cb_err_clone = callback_errors.clone();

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
                struct AliveGuard(Arc<AtomicBool>);
                impl Drop for AliveGuard {
                    fn drop(&mut self) {
                        self.0.store(false, Ordering::Release);
                    }
                }
                let _alive = AliveGuard(alive_clone);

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
                            for _ in 0..80 {
                                if stop_clone.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(10));
                            }
                            continue;
                        }
                    };
                    current_dev_name = dev.name().unwrap_or_else(|_| current_dev_name.clone());
                    {
                        let mut s = seg.lock().unwrap_or_else(|e| e.into_inner());
                        s.device_name = current_dev_name.clone();
                    }
                    let cfg_res = match channel {
                        SpeakerChannel::Them => dev.default_output_config(),
                        SpeakerChannel::You => dev.default_input_config().or_else(|orig_err| {
                            // Some laptop mic arrays (Intel SST / Bluetooth HFP) report no default config
                            // or fail on default query, but expose valid supported input configs.
                            dev.supported_input_configs()
                                .ok()
                                .and_then(|mut it| {
                                    it.find(|r| {
                                        r.min_sample_rate().0 <= 48_000
                                            && r.max_sample_rate().0 >= 16_000
                                    })
                                    .map(|r| r.with_max_sample_rate())
                                })
                                .ok_or(orig_err)
                        }),
                    };
                    let cfg = match cfg_res {
                        Ok(c) => c,
                        Err(e) => {
                            if let Some(tx) = first_notify.take() {
                                let hint = if channel == SpeakerChannel::You {
                                    format!(
                                        "Could not open microphone '{current_dev_name}': {e}. Check Windows Settings → Privacy & security → Microphone."
                                    )
                                } else {
                                    e.to_string()
                                };
                                let _ = tx.send(Err(hint));
                                return;
                            }
                            for _ in 0..80 {
                                if stop_clone.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(10));
                            }
                            continue;
                        }
                    };
                    let sample_format = cfg.sample_format();
                    let src_rate = cfg.sample_rate().0;
                    let channels = cfg.channels() as usize;
                    let stream_cfg: cpal::StreamConfig = cfg.into();

                    let seg_cb = seg.clone();
                    let last_cb_ref = last_cb_at.clone();
                    let last_cb_ms_cb = last_cb_ms_clone.clone();
                    let tel_cb = telemetry_tx.clone();
                    let emit_cb = segment_tx.clone();
                    let stop_cb = stop_clone.clone();
                    let paused_cb = paused_clone.clone();
                    let cb_err_ref = cb_err_clone.clone();
                    let handle_f32 = move |samples: &[f32]| {
                        if stop_cb.load(Ordering::Relaxed) {
                            return;
                        }
                        last_cb_ms_cb.store(now_epoch_ms(), Ordering::Relaxed);
                        if paused_cb.load(Ordering::Relaxed) {
                            return;
                        }
                        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                            {
                                let mut t = last_cb_ref.lock().unwrap_or_else(|e| e.into_inner());
                                *t = std::time::Instant::now();
                            }
                            let pcm16k = downmix_and_resample_16k(samples, channels, src_rate);
                            let mut s = seg_cb.lock().unwrap_or_else(|e| e.into_inner());
                            let (tel, maybe_seg) = s.push_16k(&pcm16k);
                            let _ = tel_cb.send(tel);
                            if let Some(captured) = maybe_seg {
                                let _ = emit_cb.send(captured);
                            }
                        }));
                    };
                    let err_fn = move |err| {
                        cb_err_ref.fetch_add(1, Ordering::Relaxed);
                        tracing::warn!("WASAPI stream callback error: {err}");
                    };
                    let stream_res = match sample_format {
                        cpal::SampleFormat::F32 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[f32], _: &cpal::InputCallbackInfo| handle_f32(data),
                            err_fn,
                            None,
                        ),
                        cpal::SampleFormat::F64 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[f64], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> = data.iter().map(|&s| s as f32).collect();
                                handle_f32(&converted);
                            },
                            err_fn,
                            None,
                        ),
                        cpal::SampleFormat::I16 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[i16], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> =
                                    data.iter().map(|&s| s as f32 / 32768.0).collect();
                                handle_f32(&converted);
                            },
                            err_fn,
                            None,
                        ),
                        cpal::SampleFormat::I32 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[i32], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> = data
                                    .iter()
                                    .map(|&s| (s as f64 / 2_147_483_648.0) as f32)
                                    .collect();
                                handle_f32(&converted);
                            },
                            err_fn,
                            None,
                        ),
                        cpal::SampleFormat::I8 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[i8], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> =
                                    data.iter().map(|&s| s as f32 / 128.0).collect();
                                handle_f32(&converted);
                            },
                            err_fn,
                            None,
                        ),
                        cpal::SampleFormat::U16 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[u16], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> = data
                                    .iter()
                                    .map(|&s| (s as f32 - 32768.0) / 32768.0)
                                    .collect();
                                handle_f32(&converted);
                            },
                            err_fn,
                            None,
                        ),
                        cpal::SampleFormat::U32 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[u32], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> = data
                                    .iter()
                                    .map(|&s| {
                                        ((s as f64 - 2_147_483_648.0) / 2_147_483_648.0) as f32
                                    })
                                    .collect();
                                handle_f32(&converted);
                            },
                            err_fn,
                            None,
                        ),
                        cpal::SampleFormat::U8 => dev.build_input_stream(
                            &stream_cfg,
                            move |data: &[u8], _: &cpal::InputCallbackInfo| {
                                let converted: Vec<f32> =
                                    data.iter().map(|&s| (s as f32 - 128.0) / 128.0).collect();
                                handle_f32(&converted);
                            },
                            err_fn,
                            None,
                        ),
                        other => {
                            if let Some(tx) = first_notify.take() {
                                let _ = tx.send(Err(format!(
                                    "Unsupported WASAPI sample format on '{current_dev_name}': {other:?}"
                                )));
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
                                for _ in 0..80 {
                                    if stop_clone.load(Ordering::Relaxed) {
                                        return;
                                    }
                                    std::thread::sleep(std::time::Duration::from_millis(10));
                                }
                                continue;
                            }
                            if let Some(tx) = first_notify.take() {
                                let _ = tx.send(Ok(()));
                            }
                            let mut last_dev_check = std::time::Instant::now();
                            // Watchdog loop (10ms tick for crisp <15ms shutdown response!):
                            // 1. Flush any in-progress utterance immediately on Pause or after 650ms of digital silence
                            // 2. Check every 2s for Windows default audio device hot-swap (skipped when paused/stopping!)
                            while !stop_clone.load(Ordering::Relaxed) {
                                std::thread::sleep(std::time::Duration::from_millis(10));
                                if stop_clone.load(Ordering::Relaxed) {
                                    break;
                                }
                                if flush_clone.swap(false, Ordering::AcqRel) {
                                    let mut s = seg.lock().unwrap_or_else(|e| e.into_inner());
                                    if let Some(captured) = s.flush_tail() {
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
                                    continue;
                                }
                                if paused_clone.load(Ordering::Relaxed) {
                                    continue;
                                }
                                let idle_ms = last_cb_at
                                    .lock()
                                    .unwrap_or_else(|e| e.into_inner())
                                    .elapsed()
                                    .as_millis();
                                if idle_ms >= 650 {
                                    let mut s = seg.lock().unwrap_or_else(|e| e.into_inner());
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
                                if follow_default
                                    && !stop_clone.load(Ordering::Relaxed)
                                    && last_dev_check.elapsed().as_secs() >= 2
                                {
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
                                let mut s = seg.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(captured) = s.flush_tail() {
                                    let _ = segment_tx.send(captured);
                                }
                            }
                        }
                        Err(e) => {
                            if let Some(tx) = first_notify.take() {
                                let kind_label = if channel == SpeakerChannel::You {
                                    "microphone input"
                                } else {
                                    "WASAPI loopback"
                                };
                                let hint = if channel == SpeakerChannel::You {
                                    format!(
                                        "Failed to build {kind_label} stream on '{current_dev_name}': {e}. Check Windows Settings → Privacy & security → Microphone."
                                    )
                                } else {
                                    format!("Failed to build {kind_label} stream on '{current_dev_name}': {e}")
                                };
                                let _ = tx.send(Err(hint));
                                return;
                            }
                            for _ in 0..80 {
                                if stop_clone.load(Ordering::Relaxed) {
                                    return;
                                }
                                std::thread::sleep(std::time::Duration::from_millis(10));
                            }
                        }
                    }
                }
            })
            .map_err(|e| AudioError::DeviceNotFound(format!("spawn audio thread failed: {e}")))?;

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
            paused_flag,
            flush_flag,
            alive_flag,
            last_cb_epoch_ms,
            callback_errors,
            join: Some(join),
        })
    }

    /// Instant (<1ms) pause/resume without closing or reopening the OS audio stream.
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

    pub fn last_callback_age_ms(&self) -> u64 {
        now_epoch_ms().saturating_sub(self.last_cb_epoch_ms.load(Ordering::Relaxed))
    }

    pub fn callback_error_count(&self) -> u64 {
        self.callback_errors.load(Ordering::Relaxed)
    }

    pub fn signal_stop(&self) {
        self.stop_flag.store(true, Ordering::SeqCst);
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

fn normalize_requested_device_name(raw: &str) -> &str {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed
        .strip_prefix("out:")
        .or_else(|| trimmed.strip_prefix("in:"))
    {
        if let Some((_, name)) = rest.split_once(':') {
            let n = name.trim();
            if !n.is_empty() {
                return n;
            }
        }
    }
    trimmed
}

fn select_device(
    host: &cpal::Host,
    channel: SpeakerChannel,
    requested: Option<&str>,
) -> Result<cpal::Device, AudioError> {
    if let Some(req) = requested.filter(|s| !s.trim().is_empty() && *s != "default") {
        let clean = normalize_requested_device_name(req);
        let needle = clean.to_lowercase();
        let list: Vec<cpal::Device> = match channel {
            SpeakerChannel::Them => host.output_devices().map(|d| d.collect()).unwrap_or_default(),
            SpeakerChannel::You => host.input_devices().map(|d| d.collect()).unwrap_or_default(),
        };
        // Prefer exact case-insensitive name match before substring fallback.
        let mut partial_match = None;
        for d in list {
            if let Ok(name) = d.name() {
                let low = name.to_lowercase();
                if low == needle {
                    return Ok(d);
                }
                if partial_match.is_none() && low.contains(&needle) {
                    partial_match = Some(d);
                }
            }
        }
        if let Some(d) = partial_match {
            return Ok(d);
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
    fn resampler_attenuates_stopband_aliasing_48k_to_16k() {
        let src_rate = 48_000u32;
        let sine: Vec<f32> = (0..src_rate)
            .map(|i| (2.0 * std::f32::consts::PI * 12_000.0 * i as f32 / src_rate as f32).sin())
            .collect();
        let down = downmix_and_resample_16k(&sine, 1, src_rate);
        let (orig_rms, _) = compute_rms_peak(&sine);
        let (alias_rms, _) = compute_rms_peak(&down[100..down.len() - 100]);
        assert!(
            alias_rms / orig_rms < 0.02,
            "excessive 12kHz aliasing: {:.2}%",
            (alias_rms / orig_rms) * 100.0
        );
    }

    #[test]
    fn energy_threshold_sanitizes_nan_and_zero() {
        let mut seg = SpeechSegmenter::new(SpeakerChannel::Them, f32::NAN, MaxSpeechMode::Auto);
        let (tel, _) = seg.push_16k(&vec![0.25f32; 1600]);
        assert!(tel.speaking);
        let mut zero_seg = SpeechSegmenter::new(SpeakerChannel::Them, 0.0, MaxSpeechMode::Auto);
        let (tel0, _) = zero_seg.push_16k(&vec![0.0f32; 1600]);
        assert!(!tel0.speaking);
    }

    #[test]
    fn vad_gate_and_timing_profile_filter_non_speech_and_speed_partials() {
        let mut seg = SpeechSegmenter::new(SpeakerChannel::Them, 0.05, MaxSpeechMode::Auto);
        seg.set_timing_profile(0.55, 0.60);
        // Reject loud chunks when secondary VAD gate says non-speech (e.g. music/SFX).
        seg.set_vad_gate(Some(Arc::new(|_| false)));
        let loud = vec![0.3f32; 1600];
        for _ in 0..8 {
            let (tel, out) = seg.push_16k(&loud);
            assert!(!tel.speaking);
            assert!(out.is_none());
        }
        // Accept loud chunks when gate reports speech; partial emits at 0.60s cadence.
        seg.set_vad_gate(Some(Arc::new(|_| true)));
        let mut saw_partial = false;
        for _ in 0..7 {
            let (_, out) = seg.push_16k(&loud);
            if matches!(out, Some(ref c) if c.partial) {
                saw_partial = true;
            }
        }
        assert!(saw_partial, "expected partial under 0.60s cadence");
    }

    #[test]
    fn adaptive_noise_floor_tracks_hiss_and_valley_backtrack_hits_midpoint() {
        let mut seg = SpeechSegmenter::new(SpeakerChannel::Them, 0.006, MaxSpeechMode::Auto);
        let hiss = vec![0.017f32; 1600]; // constant tape hiss above static 0.006
        let speech = vec![0.08f32; 1600];
        // Learn noise floor from alternating speech and hiss.
        for _ in 0..8 {
            seg.push_16k(&speech);
        }
        for _ in 0..4 {
            seg.push_16k(&hiss);
        }
        // Now continuous hiss must NOT keep segmenter stuck in speaking mode.
        let mut emitted = None;
        for _ in 0..16 {
            let (_, out) = seg.push_16k(&hiss);
            if matches!(out, Some(ref c) if !c.partial) {
                emitted = out;
                break;
            }
        }
        assert!(emitted.is_some(), "expected natural silence flush on hiss floor");
        assert!(!seg.is_speaking());

        // Valley backtrack must cut inside a 60ms quiet gap planted inside continuous speech.
        let mut seg2 = SpeechSegmenter::new(SpeakerChannel::Them, 0.006, MaxSpeechMode::Fixed);
        seg2.adaptive.current_max_sec = 4.0;
        let loud = vec![0.2f32; 1600]; // 100ms
        let mut gap_chunk = vec![0.2f32; 1600];
        // Quiet 60ms gap centered at 40..100ms inside chunk #32 (3.20s..3.30s -> midpoint 3.27s)
        for s in &mut gap_chunk[640..1600] {
            *s = 0.0;
        }
        let mut cut = None;
        for i in 0..42 {
            let chunk = if i == 32 { &gap_chunk } else { &loud };
            let (_, out) = seg2.push_16k(chunk);
            if let Some(c) = out {
                if !c.partial {
                    cut = Some(c);
                    break;
                }
            }
        }
        let c = cut.expect("expected forced valley backtrack cut");
        assert!(
            (c.duration_sec - 3.27).abs() < 0.05,
            "expected cut near quiet gap midpoint 3.27s, got {:.3}s",
            c.duration_sec
        );

        // Clause-pause priority: a 280ms pause at 2.20..2.48s (before total/2) must beat a
        // 60ms intra-word plosive dip at 4.60..4.66s inside a 6.5s utterance.
        let mut seg3 = SpeechSegmenter::new(SpeakerChannel::Them, 0.006, MaxSpeechMode::Fixed);
        seg3.adaptive.current_max_sec = 6.5;
        let mut plosive_chunk = vec![0.2f32; 1600];
        for s in &mut plosive_chunk[0..960] {
            *s = 0.0; // 60ms closure (e.g. /t/ in "ajustado")
        }
        let silent = vec![0.0f32; 1600];
        let mut pause_cut = None;
        for i in 0..66 {
            let chunk = if (22..25).contains(&i) {
                &silent // 300ms real clause pause (2.20..2.50s -> midpoint 2.35s)
            } else if i == 46 {
                &plosive_chunk
            } else {
                &loud
            };
            let (_, out) = seg3.push_16k(chunk);
            if let Some(c) = out {
                if !c.partial {
                    pause_cut = Some(c);
                    break;
                }
            }
        }
        let pc = pause_cut.expect("expected clause-pause backtrack cut");
        assert!(
            (pc.duration_sec - 2.35).abs() < 0.06,
            "expected cut at 2.35s clause pause (not 4.6s plosive), got {:.3}s",
            pc.duration_sec
        );
    }

    #[test]
    fn lists_system_audio_devices_without_panicking() {
        let devs = list_audio_devices();
        // On a Windows desktop there are usually >= 1 devices; in headless CI 0 is also valid
        for d in &devs {
            assert!(!d.name.is_empty());
        }
    }

    #[test]
    fn resampler_attenuates_stopband_aliasing_44100_to_16k() {
        let src_rate = 44_100u32;
        let sine: Vec<f32> = (0..src_rate)
            .map(|i| (2.0 * std::f32::consts::PI * 11_000.0 * i as f32 / src_rate as f32).sin())
            .collect();
        let down = downmix_and_resample_16k(&sine, 1, src_rate);
        let (orig_rms, _) = compute_rms_peak(&sine);
        let (alias_rms, _) = compute_rms_peak(&down[100..down.len() - 100]);
        assert!(
            alias_rms / orig_rms < 0.02,
            "excessive 11kHz aliasing on 44.1k->16k: {:.2}%",
            (alias_rms / orig_rms) * 100.0
        );
    }

    #[test]
    fn normalize_mic_segment_boosts_quiet_voice_and_ignores_silence() {
        // Silence/hiss below peak threshold must stay untouched.
        let mut hiss = vec![0.003f32; 1600];
        normalize_mic_segment(&mut hiss);
        assert!((hiss[0] - 0.003).abs() < 1e-6);

        // Quiet laptop voice (RMS ~0.014, peak ~0.020) gets boosted cleanly without clipping.
        let mut quiet: Vec<f32> = (0..1600)
            .map(|i| 0.020 * (2.0 * std::f32::consts::PI * 300.0 * i as f32 / 16_000.0).sin())
            .collect();
        normalize_mic_segment(&mut quiet);
        let (rms, peak) = compute_rms_peak(&quiet);
        assert!(rms > 0.06, "expected quiet mic boost, got rms={rms}");
        assert!(peak <= 0.91, "expected peak headroom, got peak={peak}");
    }

    #[test]
    fn normalize_requested_device_name_strips_id_prefix() {
        assert_eq!(
            normalize_requested_device_name("in:0:Microphone Array (Intel SST)"),
            "Microphone Array (Intel SST)"
        );
        assert_eq!(
            normalize_requested_device_name("out:1:Speakers (Realtek)"),
            "Speakers (Realtek)"
        );
        assert_eq!(normalize_requested_device_name("Headphones"), "Headphones");
    }
}
