//! Pure-Rust Kaldi-compatible 80-bin Log Mel Filterbank (`fbank`) + per-utterance CMN
//! matching WeSpeaker `voxceleb_resnet34_LM.onnx` preprocessing:
//! - Input: 16 kHz mono float32 PCM in `[-1.0, 1.0]`
//! - Scales by `32768.0` (Kaldi int16 range)
//! - Per-frame DC offset removal + pre-emphasis (`0.97`) + Povey window (25ms / 400 samples)
//! - 10ms hop (`160` samples), 512-point radix-2 FFT, power spectrum
//! - 80 HTK Mel triangular filters (`20 Hz..7600 Hz`), natural log
//! - Per-utterance mean subtraction (CMN) returning flat `[T * 80]` row-major tensor data

use std::f32::consts::PI;
use std::sync::OnceLock;

pub const SAMPLE_RATE: usize = 16_000;
pub const FRAME_LEN: usize = 400; // 25 ms
pub const FRAME_SHIFT: usize = 160; // 10 ms
pub const FFT_SIZE: usize = 512;
pub const NUM_MELS: usize = 80;
const PRE_EMPH: f32 = 0.97;
const LOG_FLOOR: f32 = 1.192_092_9e-7; // f32::EPSILON

fn hz_to_mel_htk(hz: f32) -> f32 {
    1127.0 * (1.0 + hz / 700.0).ln()
}

/// WeSpeaker `voxceleb_resnet34_LM.onnx` uses `torchaudio.compliance.kaldi.fbank` defaults:
/// `low_freq = 20.0`, `high_freq = 0.0` (Nyquist = 8000 Hz at 16 kHz) and Hamming window.
fn mel_bank() -> &'static [Vec<(usize, f32)>] {
    static BANK: OnceLock<Vec<Vec<(usize, f32)>>> = OnceLock::new();
    BANK.get_or_init(|| {
        let f_low = 20.0f32;
        let f_high = (SAMPLE_RATE as f32) * 0.5; // 8000.0 Hz (Kaldi high_freq=0)
        let mel_low = hz_to_mel_htk(f_low);
        let mel_high = hz_to_mel_htk(f_high);
        let mel_delta = (mel_high - mel_low) / (NUM_MELS + 1) as f32;
        let fft_bin_width = SAMPLE_RATE as f32 / FFT_SIZE as f32;
        let half_fft = FFT_SIZE / 2;

        let mut bank = Vec::with_capacity(NUM_MELS);
        for b in 0..NUM_MELS {
            let left_mel = mel_low + b as f32 * mel_delta;
            let center_mel = mel_low + (b + 1) as f32 * mel_delta;
            let right_mel = mel_low + (b + 2) as f32 * mel_delta;
            let mut weights = Vec::new();
            for k in 0..=half_fft {
                let mel = hz_to_mel_htk(k as f32 * fft_bin_width);
                if mel > left_mel && mel < right_mel {
                    let w = if mel <= center_mel {
                        (mel - left_mel) / (center_mel - left_mel)
                    } else {
                        (right_mel - mel) / (right_mel - center_mel)
                    };
                    if w > 0.0 {
                        weights.push((k, w));
                    }
                }
            }
            bank.push(weights);
        }
        bank
    })
}

fn hamming_window() -> &'static [f32; FRAME_LEN] {
    static WIN: OnceLock<[f32; FRAME_LEN]> = OnceLock::new();
    WIN.get_or_init(|| {
        let mut win = [0.0f32; FRAME_LEN];
        let denom = (FRAME_LEN - 1) as f32;
        for (i, slot) in win.iter_mut().enumerate() {
            *slot = 0.54 - 0.46 * (2.0 * PI * i as f32 / denom).cos();
        }
        win
    })
}

/// Remove leading, trailing, and long intra-utterance silence frames BEFORE Kaldi fbank + CMN.
/// Without silence trimming, `ln(1e-7) ≈ -15.9` silent frames drag per-utterance CMN `bin_means`
/// wildly negative and crush cosine similarity on the exact same speaker!
/// Returns `(voiced_pcm, voiced_duration_sec)`.
pub fn trim_silence_for_embedding(pcm: &[f32]) -> (Vec<f32>, f32) {
    const WIN: usize = 320; // 20ms frames at 16kHz
    if pcm.len() < WIN {
        return (pcm.to_vec(), pcm.len() as f32 / SAMPLE_RATE as f32);
    }
    let n_frames = pcm.len() / WIN;
    let mut rms_list = Vec::with_capacity(n_frames);
    for f in 0..n_frames {
        let slice = &pcm[f * WIN..(f + 1) * WIN];
        let sum_sq: f32 = slice.iter().map(|&s| s * s).sum();
        rms_list.push((sum_sq / WIN as f32).sqrt());
    }
    let mut sorted = rms_list.clone();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let p90 = sorted[((sorted.len() - 1) as f32 * 0.90) as usize];
    if p90 < 0.0025 {
        return (Vec::new(), 0.0);
    }
    let thresh = (p90 * 0.12).clamp(0.0035, 0.028);
    let mut active = vec![false; n_frames];
    for (i, &r) in rms_list.iter().enumerate() {
        if r >= thresh {
            let lo = i.saturating_sub(2);
            let hi = (i + 2).min(n_frames - 1);
            for slot in &mut active[lo..=hi] {
                *slot = true;
            }
        }
    }
    let mut out = Vec::with_capacity(pcm.len());
    for (i, &keep) in active.iter().enumerate() {
        if keep {
            out.extend_from_slice(&pcm[i * WIN..(i + 1) * WIN]);
        }
    }
    let dur = out.len() as f32 / SAMPLE_RATE as f32;
    (out, dur)
}

/// In-place iterative radix-2 Cooley-Tukey FFT (`n` must be a power of 2).
fn fft_in_place(re: &mut [f32], im: &mut [f32]) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    // Bit-reversal permutation
    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while j & bit != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let ang = -2.0 * PI / len as f32;
        let wlen_re = ang.cos();
        let wlen_im = ang.sin();
        let mut start = 0usize;
        while start < n {
            let mut wr = 1.0f32;
            let mut wi = 0.0f32;
            for k in 0..half {
                let u_re = re[start + k];
                let u_im = im[start + k];
                let v_re = re[start + k + half] * wr - im[start + k + half] * wi;
                let v_im = re[start + k + half] * wi + im[start + k + half] * wr;
                re[start + k] = u_re + v_re;
                im[start + k] = u_im + v_im;
                re[start + k + half] = u_re - v_re;
                im[start + k + half] = u_im - v_im;
                let next_wr = wr * wlen_re - wi * wlen_im;
                wi = wr * wlen_im + wi * wlen_re;
                wr = next_wr;
            }
            start += len;
        }
        len <<= 1;
    }
}

/// Extract CMN-normalized `[num_frames, 80]` Kaldi log-Mel filterbanks (row-major).
/// Returns `None` if `pcm` is shorter than one 25ms frame.
pub fn compute_kaldi_fbank_cmn(pcm: &[f32]) -> Option<(usize, Vec<f32>)> {
    if pcm.len() < FRAME_LEN {
        return None;
    }
    let num_frames = 1 + (pcm.len() - FRAME_LEN) / FRAME_SHIFT;
    let window = hamming_window();
    let mel_bank = mel_bank();
    let mut feats = vec![0.0f32; num_frames * NUM_MELS];

    let mut frame = [0.0f32; FRAME_LEN];
    let mut re = [0.0f32; FFT_SIZE];
    let mut im = [0.0f32; FFT_SIZE];
    let mut power = [0.0f32; FFT_SIZE / 2 + 1];

    for t in 0..num_frames {
        let start = t * FRAME_SHIFT;
        let mut mean = 0.0f64;
        for (i, dst) in frame.iter_mut().enumerate() {
            let s = pcm[start + i].clamp(-1.0, 1.0) * 32_768.0;
            *dst = s;
            mean += s as f64;
        }
        let mean = (mean / FRAME_LEN as f64) as f32;

        // Remove DC offset, apply pre-emphasis, apply Povey window.
        let mut prev = frame[0] - mean;
        re.fill(0.0);
        im.fill(0.0);
        for (i, &raw) in frame.iter().enumerate() {
            let cur = raw - mean;
            let pre = if i == 0 {
                cur - PRE_EMPH * cur
            } else {
                cur - PRE_EMPH * prev
            };
            prev = cur;
            re[i] = pre * window[i];
        }

        fft_in_place(&mut re, &mut im);
        for k in 0..=FFT_SIZE / 2 {
            power[k] = re[k] * re[k] + im[k] * im[k];
        }

        let row = &mut feats[t * NUM_MELS..(t + 1) * NUM_MELS];
        for (m, weights) in mel_bank.iter().enumerate() {
            let mut energy = 0.0f32;
            for &(bin, w) in weights {
                energy += power[bin] * w;
            }
            row[m] = energy.max(LOG_FLOOR).ln();
        }
    }

    // Per-utterance CMN (Cepstral Mean Normalization) across all time frames.
    let inv_t = 1.0 / num_frames as f32;
    let mut bin_means = [0.0f32; NUM_MELS];
    for t in 0..num_frames {
        let row = &feats[t * NUM_MELS..(t + 1) * NUM_MELS];
        for (m, &v) in row.iter().enumerate() {
            bin_means[m] += v;
        }
    }
    for m in &mut bin_means {
        *m *= inv_t;
    }
    for t in 0..num_frames {
        let row = &mut feats[t * NUM_MELS..(t + 1) * NUM_MELS];
        for (m, v) in row.iter_mut().enumerate() {
            *v -= bin_means[m];
        }
    }

    Some((num_frames, feats))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fbank_shape_cmn_zero_mean_and_dc_invariant() {
        let n = SAMPLE_RATE; // 1 second
        let mut tone_a = Vec::with_capacity(n);
        let mut tone_b = Vec::with_capacity(n);
        // Broadband multi-harmonic test signal so every mel bin stays well above FFT float noise floor.
        for i in 0..n {
            let t = i as f32 / SAMPLE_RATE as f32;
            let s = 0.15 * (2.0 * PI * 220.0 * t).sin()
                + 0.12 * (2.0 * PI * 750.0 * t).sin()
                + 0.10 * (2.0 * PI * 2100.0 * t).sin()
                + 0.08 * (2.0 * PI * 4800.0 * t).sin();
            tone_a.push(s);
            tone_b.push((s + 0.1).clamp(-1.0, 1.0));
        }
        let (frames, fa) = compute_kaldi_fbank_cmn(&tone_a).unwrap();
        let (frames_b, fb) = compute_kaldi_fbank_cmn(&tone_b).unwrap();
        assert_eq!(frames, 98);
        assert_eq!(frames_b, frames);
        assert_eq!(fa.len(), frames * NUM_MELS);
        assert!(fa.iter().all(|v| v.is_finite()));

        // Mean of every mel bin after CMN must be ~0.
        for m in 0..NUM_MELS {
            let sum: f32 = (0..frames).map(|t| fa[t * NUM_MELS + m]).sum();
            assert!((sum / frames as f32).abs() < 1e-4);
        }

        // DC offset removal ensures shifted signal produces nearly identical features.
        let rms_diff = (fa
            .iter()
            .zip(fb.iter())
            .map(|(a, b)| (a - b) * (a - b))
            .sum::<f32>()
            / fa.len() as f32)
            .sqrt();
        assert!(rms_diff < 1e-3, "DC offset leaked into fbank: rms_diff={rms_diff}");
    }
}
