//! Pure Rust core algorithms for SeaVoice:
//! - LocalAgreement-2 multilingual incremental ASR stabilizer (EN, CJK, Persian)
//! - Adaptive VAD max-speech controller (3–8s auto vs fixed)
//! - Dual-channel Meeting turn mixer (You vs Them with echo guard)
//! - Subtitle long-text layout normalizer
//! - Log & error secret redactor

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::sync::OnceLock;
use unicode_normalization::UnicodeNormalization;

// ── 1. LocalAgreement-2 (EN + CJK + Persian) ──

fn is_cjk(ch: char) -> bool {
    let o = ch as u32;
    matches!(
        o,
        0x1100..=0x11FF
            | 0x2E80..=0x2FDF
            | 0x3040..=0x30FF
            | 0x31F0..=0x31FF
            | 0x3400..=0x4DBF
            | 0x4E00..=0x9FFF
            | 0xAC00..=0xD7AF
            | 0xF900..=0xFAFF
            | 0xFF66..=0xFF9D
    )
}

fn is_wide(ch: char) -> bool {
    let o = ch as u32;
    is_cjk(ch) || matches!(o, 0x3000..=0x303F | 0xFF00..=0xFFEF)
}

fn is_no_space_before(ch: char) -> bool {
    matches!(
        ch,
        '.' | ',' | '!' | '?' | ';' | ':' | '%' | ')' | ']' | '}' | '\'' | '"' | '،' | '؛' | '؟'
    )
}

pub fn normalize_token(text: &str) -> String {
    text.nfkc()
        .flat_map(char::to_lowercase)
        .filter(|c| !c.is_whitespace() && !c.is_ascii_punctuation() && !matches!(c, '،' | '؛' | '؟' | '。' | '、' | '！' | '？'))
        .collect()
}

pub fn tokenize(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut buf = String::new();
    for ch in text.chars() {
        if ch.is_whitespace() {
            if !buf.is_empty() {
                out.push(std::mem::take(&mut buf));
            }
            continue;
        }
        if is_cjk(ch) {
            if !buf.is_empty() {
                out.push(std::mem::take(&mut buf));
            }
            out.push(ch.to_string());
            continue;
        }
        buf.push(ch);
    }
    if !buf.is_empty() {
        out.push(buf);
    }
    out
}

pub fn detokenize(tokens: &[String]) -> String {
    let mut out = String::new();
    for tok in tokens {
        if tok.is_empty() {
            continue;
        }
        if let (Some(prev), Some(first)) = (out.chars().last(), tok.chars().next()) {
            if !(is_wide(prev) || is_wide(first) || is_no_space_before(first) || matches!(prev, '(' | '[' | '{')) {
                out.push(' ');
            }
        }
        out.push_str(tok);
    }
    out
}

#[derive(Default, Debug, Clone)]
pub struct HypothesisBuffer {
    confirmed: Vec<String>,
    previous: Vec<String>,
}

impl HypothesisBuffer {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.confirmed.clear();
        self.previous.clear();
    }

    pub fn insert(&mut self, hyp_tokens: &[String]) -> Vec<String> {
        let rest = self.strip_confirmed_prefix(hyp_tokens);
        let common = self
            .previous
            .iter()
            .zip(rest.iter())
            .take_while(|(a, b)| normalize_token(a) == normalize_token(b))
            .count();
        let newly: Vec<String> = rest[..common].to_vec();
        self.confirmed.extend(newly.iter().cloned());
        self.previous = rest[common..].to_vec();
        newly
    }

    pub fn flush(&mut self) -> Vec<String> {
        let tail = std::mem::take(&mut self.previous);
        self.confirmed.extend(tail.iter().cloned());
        tail
    }

    pub fn confirmed_text(&self) -> String {
        detokenize(&self.confirmed)
    }

    fn strip_confirmed_prefix<'a>(&self, hyp: &'a [String]) -> &'a [String] {
        if self.confirmed.is_empty() || hyp.is_empty() {
            return hyp;
        }
        let n = self.confirmed.len().min(hyp.len());
        let matched = self.confirmed[..n]
            .iter()
            .zip(hyp[..n].iter())
            .take_while(|(a, b)| normalize_token(a) == normalize_token(b))
            .count();
        &hyp[matched..]
    }
}

// ── 2. Adaptive VAD Max-Speech Controller (3–8s Auto vs Fixed) ──

pub const AUTO_MAX_MIN_SEC: f32 = 3.0;
pub const AUTO_MAX_MAX_SEC: f32 = 8.0;
pub const AUTO_MAX_CONTINUOUS_SEC: f32 = 4.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MaxSpeechMode {
    Auto,
    Fixed,
}

#[derive(Debug, Clone)]
pub struct AdaptiveMaxSpeech {
    pub mode: MaxSpeechMode,
    pub min_speech_sec: f32,
    pub fixed_max_sec: f32,
    pub current_max_sec: f32,
    history: VecDeque<(f32, bool)>,
}

impl AdaptiveMaxSpeech {
    pub fn new(mode: MaxSpeechMode, min_speech_sec: f32, fixed_max_sec: f32) -> Self {
        let start = if mode == MaxSpeechMode::Auto {
            5.0f32.clamp(AUTO_MAX_MIN_SEC, AUTO_MAX_MAX_SEC)
        } else {
            fixed_max_sec
        };
        Self {
            mode,
            min_speech_sec,
            fixed_max_sec,
            current_max_sec: start,
            history: VecDeque::with_capacity(20),
        }
    }

    pub fn record_utterance(&mut self, seconds: f32, forced_cut: bool) -> f32 {
        if self.history.len() == 20 {
            self.history.pop_front();
        }
        self.history.push_back((seconds, forced_cut));
        if self.mode == MaxSpeechMode::Fixed {
            self.current_max_sec = self.fixed_max_sec;
            return self.current_max_sec;
        }
        if self.history.len() < 4 {
            return self.current_max_sec;
        }
        let mut natural: Vec<f32> = self
            .history
            .iter()
            .filter(|(_, forced)| !*forced)
            .map(|(d, _)| *d)
            .collect();
        let continuous_ratio = 1.0 - (natural.len() as f32 / self.history.len() as f32);
        let raw_target = if natural.len() >= 3 && continuous_ratio < 0.5 {
            natural.sort_by(|a, b| a.total_cmp(b));
            let idx = ((natural.len() as f32 * 0.75) as usize).min(natural.len() - 1);
            natural[idx] * 1.2
        } else {
            AUTO_MAX_CONTINUOUS_SEC
        };
        let lo = AUTO_MAX_MIN_SEC.max(self.min_speech_sec + 1.0);
        let target = raw_target.clamp(lo, AUTO_MAX_MAX_SEC);
        let delta = (target - self.current_max_sec).clamp(-0.5, 0.5);
        self.current_max_sec += delta;
        self.current_max_sec
    }
}

// ── 3. Dual-Channel Meeting Turn Mixer (You vs Them + Echo Guard) ──

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SpeakerChannel {
    You,
    Them,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeetingTurn {
    pub channel: SpeakerChannel,
    pub ts_sec: f64,
    pub text: String,
    pub translation: Option<String>,
}

/// Drops microphone bleed that duplicates recent system audio ("Them") within `echo_window_sec`.
pub fn is_likely_mic_echo(
    mic_text: &str,
    mic_ts: f64,
    recent_them_turns: &[MeetingTurn],
    echo_window_sec: f64,
) -> bool {
    let norm_mic = normalize_token(mic_text);
    if norm_mic.len() < 4 {
        return false;
    }
    recent_them_turns.iter().rev().any(|t| {
        if t.channel != SpeakerChannel::Them || (mic_ts - t.ts_sec).abs() > echo_window_sec {
            return false;
        }
        let norm_them = normalize_token(&t.text);
        !norm_them.is_empty() && (norm_them.contains(&norm_mic) || norm_mic.contains(&norm_them))
    })
}

// ── 4. Secret Redactor ──

pub fn redact_secrets(input: &str) -> String {
    static RE_SK: OnceLock<Regex> = OnceLock::new();
    static RE_BEARER: OnceLock<Regex> = OnceLock::new();
    static RE_URL: OnceLock<Regex> = OnceLock::new();

    let sk = RE_SK.get_or_init(|| Regex::new(r"\bsk-[A-Za-z0-9_-]{12,}\b").unwrap());
    let bearer =
        RE_BEARER.get_or_init(|| Regex::new(r"(?i)\b(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}").unwrap());
    let url = RE_URL
        .get_or_init(|| Regex::new(r"(?i)([a-z][a-z0-9+.-]*://[^/\s:@]+:)([^/\s@]+)(@)").unwrap());

    let s1 = sk.replace_all(input, "sk-***");
    let s2 = bearer.replace_all(&s1, "${1}***");
    url.replace_all(&s2, "${1}***${3}").into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_agreement_handles_persian_cjk_and_english() {
        let fa = tokenize("سلام، حالت چطوره؟");
        assert_eq!(detokenize(&fa), "سلام، حالت چطوره؟");

        let ja = tokenize("こんにちは世界");
        assert_eq!(ja.len(), 7);
        assert_eq!(detokenize(&ja), "こんにちは世界");

        let mut buf = HypothesisBuffer::new();
        assert!(buf.insert(&tokenize("Hello world how are")).is_empty());
        let c1 = buf.insert(&tokenize("Hello world how is"));
        assert_eq!(detokenize(&c1), "Hello world how");
        let c2 = buf.insert(&tokenize("Hello world how is everything today"));
        assert_eq!(detokenize(&c2), "is");
        assert_eq!(detokenize(&buf.flush()), "everything today");
    }

    #[test]
    fn adaptive_vad_bounds_and_updates() {
        let mut vad = AdaptiveMaxSpeech::new(MaxSpeechMode::Auto, 1.0, 12.0);
        for _ in 0..6 {
            vad.record_utterance(2.2, false);
        }
        let short_cap = vad.current_max_sec;
        assert!((AUTO_MAX_MIN_SEC..=AUTO_MAX_MAX_SEC).contains(&short_cap));
        for _ in 0..8 {
            vad.record_utterance(7.5, false);
        }
        assert!(vad.current_max_sec > short_cap);
        assert!(vad.current_max_sec <= AUTO_MAX_MAX_SEC);
    }

    #[test]
    fn echo_guard_filters_mic_bleed() {
        let them = vec![MeetingTurn {
            channel: SpeakerChannel::Them,
            ts_sec: 10.0,
            text: "Welcome to the meeting everyone".into(),
            translation: None,
        }];
        assert!(is_likely_mic_echo("Welcome to the meeting", 10.8, &them, 2.0));
        assert!(!is_likely_mic_echo("Thanks for inviting me", 10.8, &them, 2.0));
    }

    #[test]
    fn redacts_keys_bearer_and_proxy_creds() {
        let out = redact_secrets(
            "key sk-proj-AbCdEf1234567890 Bearer tok_supersecret http://u:secretpass@127.0.0.1:7890",
        );
        assert!(!out.contains("AbCdEf1234567890"));
        assert!(!out.contains("tok_supersecret"));
        assert!(!out.contains("secretpass"));
        assert!(out.contains("127.0.0.1:7890"));
    }
}
