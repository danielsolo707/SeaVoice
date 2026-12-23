//! Pure Rust core algorithms for SeaVoice:
//! - LocalAgreement-2 multilingual incremental ASR stabilizer (EN, CJK, Persian)
//! - Adaptive VAD max-speech controller (3–8s auto vs fixed)
//! - Dual-channel Meeting turn mixer (You vs Them with echo guard)
//! - Subtitle long-text layout normalizer
//! - Log & error secret redactor

use regex::Regex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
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
        if matched > 0 {
            return &hyp[matched..];
        }
        // Revision-safe fallback: if ASR revised the first word(s) of the current
        // utterance (e.g. "I think we should" -> "We think we should leave"),
        // align the confirmed suffix against an early anchor inside `hyp` so
        // already-confirmed tokens are never duplicated.
        if self.confirmed.len() >= 2 && hyp.len() >= 2 {
            let max_tail = self.confirmed.len().min(hyp.len());
            for tail_len in (2..=max_tail).rev() {
                let c_start = self.confirmed.len() - tail_len;
                let max_h_start = (hyp.len() - tail_len).min(3);
                for h_start in 0..=max_h_start {
                    let all_match = self.confirmed[c_start..]
                        .iter()
                        .zip(hyp[h_start..h_start + tail_len].iter())
                        .all(|(a, b)| {
                            let na = normalize_token(a);
                            !na.is_empty() && na == normalize_token(b)
                        });
                    if all_match {
                        return &hyp[h_start + tail_len..];
                    }
                }
            }
        }
        hyp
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

pub const REDACT_MAX_ERROR_CHARS: usize = 4_096;

pub fn redact_secrets(input: &str) -> String {
    static RE_SK: OnceLock<Regex> = OnceLock::new();
    static RE_AIZA: OnceLock<Regex> = OnceLock::new();
    static RE_GSK: OnceLock<Regex> = OnceLock::new();
    static RE_BEARER: OnceLock<Regex> = OnceLock::new();
    static RE_TOKEN: OnceLock<Regex> = OnceLock::new();
    static RE_XAPIKEY: OnceLock<Regex> = OnceLock::new();
    static RE_URL: OnceLock<Regex> = OnceLock::new();

    // Match non-alphanumeric boundary (unlike `\b`, allows `_` such as `ERR_sk-...`).
    let sk = RE_SK.get_or_init(|| Regex::new(r"(?i)(^|[^A-Za-z0-9])sk-[A-Za-z0-9_-]{12,}").unwrap());
    let aiza = RE_AIZA.get_or_init(|| Regex::new(r"(^|[^A-Za-z0-9])AIza[A-Za-z0-9_-]{20,}").unwrap());
    let gsk = RE_GSK.get_or_init(|| Regex::new(r"(?i)(^|[^A-Za-z0-9])gsk_[A-Za-z0-9_-]{12,}").unwrap());
    let bearer =
        RE_BEARER.get_or_init(|| Regex::new(r"(?i)\b(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}").unwrap());
    let token =
        RE_TOKEN.get_or_init(|| Regex::new(r"(?i)\b(Token\s+)[A-Za-z0-9._~+/=-]{8,}").unwrap());
    let xapikey = RE_XAPIKEY.get_or_init(|| {
        Regex::new(r#"(?i)(x-api-key["']?\s*[:=]\s*["']?)[A-Za-z0-9._~+/=-]{8,}"#).unwrap()
    });
    let url = RE_URL
        .get_or_init(|| Regex::new(r"(?i)([a-z][a-z0-9+.-]*://[^/\s:@]+:)([^/\s@]+)(@)").unwrap());

    let s1 = sk.replace_all(input, "${1}sk-***");
    let s2 = aiza.replace_all(&s1, "${1}AIza***");
    let s3 = gsk.replace_all(&s2, "${1}gsk_***");
    let s4 = bearer.replace_all(&s3, "${1}***");
    let s5 = token.replace_all(&s4, "${1}***");
    let s6 = xapikey.replace_all(&s5, "${1}***");
    url.replace_all(&s6, "${1}***${3}").into_owned()
}

/// Scrub secrets from an untrusted error/body string and cap its returned length.
/// Scans up to 16 KiB before truncating so keys straddling the output cap are
/// still masked instead of leaking a prefix.
pub fn redact_and_truncate(input: &str, max_chars: usize) -> String {
    let scan_limit = max_chars.max(1).saturating_mul(4).max(16_384);
    let was_huge = input.chars().count() > scan_limit;
    let slice = match input.char_indices().nth(scan_limit) {
        Some((idx, _)) => &input[..idx],
        None => input,
    };
    let clean = redact_secrets(slice);
    let char_count = clean.chars().count();
    if char_count <= max_chars && !was_huge {
        return clean;
    }
    let cut = clean
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(clean.len());
    format!("{}…[truncated]", &clean[..cut])
}

// ── 5. Battle-Tested ASR Hallucination, Noise & Repetition Filter (ported from LiveTranslate) ──

const HALLUCINATION_EXACT: &[&str] = &[
    // English
    "thank you for watching",
    "thanks for watching",
    "please subscribe",
    "like and subscribe",
    "subscribe",
    "subtitles by",
    "thanks for listening",
    "thank you",
    // Chinese
    "谢谢观看",
    "感谢观看",
    "谢谢大家的观看",
    "谢谢收看",
    "感谢收看",
    "请订阅",
    "欢迎订阅",
    "记得订阅",
    "点赞订阅",
    "欢迎关注",
    "请关注",
    "谢谢",
    "感谢",
    "谢谢大家",
    "感谢大家",
    // Japanese
    "ありがとうございました",
    "ご視聴ありがとうございました",
    // Korean
    "구독과 좋아요",
    "시청해주셔서 감사합니다",
    // Persian
    "ممنون از تماشای شما",
    "لایک و سابسکرایب یادتون نره",
    // Symbols
    "♪",
    "♫",
    "♪♪",
];

pub fn normalize_for_hallucination(text: &str) -> String {
    let cleaned: String = text
        .chars()
        .filter(|&c| !matches!(c, '\u{200b}'..='\u{200f}' | '\u{2060}' | '\u{feff}'))
        .flat_map(char::to_lowercase)
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed
        .trim_matches(|c: char| {
            matches!(
                c,
                '"' | '\''
                    | '“'
                    | '”'
                    | '‘'
                    | '’'
                    | '「'
                    | '」'
                    | '『'
                    | '』'
                    | '（'
                    | '）'
                    | '('
                    | ')'
                    | '['
                    | ']'
                    | '.'
                    | ','
                    | '!'
                    | '?'
                    | ';'
                    | ':'
                    | '。'
                    | '、'
                    | '，'
                    | '！'
                    | '？'
                    | '…'
                    | '·'
                    | '-'
                    | '–'
                    | '—'
                    | ' '
            )
        })
        .to_string()
}

pub fn has_repeated_chars(text: &str, min_run: usize) -> bool {
    let mut prev: Option<char> = None;
    let mut run = 0usize;
    for ch in text.chars() {
        if ch.is_whitespace() {
            prev = None;
            run = 0;
            continue;
        }
        if prev == Some(ch) {
            run += 1;
            if run >= min_run {
                return true;
            }
        } else {
            prev = Some(ch);
            run = 1;
        }
    }
    false
}

/// Detects LLM or ASR decoder repetition loops (e.g. a 5+ char phrase repeating 3+ times consecutively).
/// Scans only the trailing 2,000-char window so streaming checks remain sub-millisecond even on large outputs.
pub fn detect_repetition_loop(text: &str) -> bool {
    let trimmed = text.trim();
    let tail = if trimmed.chars().count() > 2_000 {
        let skip = trimmed.chars().count() - 2_000;
        let start_byte = trimmed
            .char_indices()
            .nth(skip)
            .map(|(i, _)| i)
            .unwrap_or(0);
        &trimmed[start_byte..]
    } else {
        trimmed
    };
    let padded = format!("{tail} ");
    let chars: Vec<char> = padded.chars().collect();
    let n = chars.len();
    if n < 18 {
        return false;
    }
    let max_pat = (n / 3).min(48);
    for pat_len in 5..=max_pat {
        for start in 0..=(n - pat_len * 3) {
            let p = &chars[start..start + pat_len];
            if p.iter().all(|c| c.is_whitespace() || c.is_ascii_punctuation()) {
                continue;
            }
            if &chars[start + pat_len..start + pat_len * 2] == p
                && &chars[start + pat_len * 2..start + pat_len * 3] == p
            {
                return true;
            }
        }
    }
    false
}

pub fn is_hallucination(text: &str) -> bool {
    static RE_BRACKET: OnceLock<Regex> = OnceLock::new();
    static RE_MUSIC: OnceLock<Regex> = OnceLock::new();
    static RE_URL: OnceLock<Regex> = OnceLock::new();

    let raw = text.trim().to_lowercase();
    if raw.is_empty() {
        return true;
    }
    let bare = normalize_for_hallucination(&raw);
    if bare.is_empty() {
        return true;
    }
    if HALLUCINATION_EXACT.iter().any(|&h| raw == h || bare == h) {
        return true;
    }
    let bracket = RE_BRACKET.get_or_init(|| Regex::new(r"^\[.*\]\.?$").unwrap());
    let music = RE_MUSIC.get_or_init(|| Regex::new(r"^[♪♫\s]+$").unwrap());
    let url = RE_URL.get_or_init(|| Regex::new(r"(?i)^(www\.|https?:)").unwrap());
    if bracket.is_match(&raw) || music.is_match(&raw) || url.is_match(&raw) {
        return true;
    }
    if has_repeated_chars(&raw, 5) || detect_repetition_loop(&raw) {
        return true;
    }
    false
}

pub fn alnum_count(text: &str) -> usize {
    text.chars().filter(|c| c.is_alphanumeric()).count()
}

pub fn is_noise_segment(text: &str, seg_len_sec: f32) -> bool {
    seg_len_sec >= 2.0 && alnum_count(text) <= 3
}

pub fn exceeds_speech_rate(text: &str, seg_len_sec: f32) -> bool {
    if seg_len_sec <= 0.0 || seg_len_sec >= 1.0 {
        return false;
    }
    (text.trim().chars().count() as f32 / seg_len_sec) > 40.0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FilterRejectReason {
    Empty,
    Hallucination,
    Noise,
    SpeechRate,
}

pub fn classify_asr_segment(text: &str, seg_len_sec: f32) -> Result<(), FilterRejectReason> {
    if alnum_count(text) == 0 {
        return Err(FilterRejectReason::Empty);
    }
    if is_hallucination(text) {
        return Err(FilterRejectReason::Hallucination);
    }
    if is_noise_segment(text, seg_len_sec) {
        return Err(FilterRejectReason::Noise);
    }
    if exceeds_speech_rate(text, seg_len_sec) {
        return Err(FilterRejectReason::SpeechRate);
    }
    Ok(())
}

/// Requires `required` consecutive matching auto-detections before locking a session language.
///
/// The lock is not permanent: after locking, `required` consecutive detections of a
/// *different* language switch the lock to that language. Auto-detect models only
/// detect once per segment, so a mid-video language switch (e.g. a Chinese segment
/// followed by Japanese) must re-lock instead of silently forcing the old language
/// onto every later segment, which produces fluent but hallucinated subtitles.
#[derive(Debug, Clone)]
pub struct LanguageConsensusLock {
    required: usize,
    history: VecDeque<String>,
    locked: Option<String>,
}

/// Result of feeding one auto-detected language into [`LanguageConsensusLock`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LanguageObservation {
    /// Effective session language after this observation, if locked.
    pub locked: Option<String>,
    /// `Some((old, new))` when this observation switched an existing lock.
    pub switched: Option<(String, String)>,
}

impl LanguageConsensusLock {
    pub fn new(required: usize) -> Self {
        Self {
            required: required.max(1),
            history: VecDeque::with_capacity(required.max(1)),
            locked: None,
        }
    }

    pub fn locked(&self) -> Option<&str> {
        self.locked.as_deref()
    }

    pub fn reset(&mut self) {
        self.history.clear();
        self.locked = None;
    }

    pub fn observe(&mut self, lang: &str) -> Option<&str> {
        self.observe_detailed(lang);
        self.locked.as_deref()
    }

    /// Feed one VAD segment's auto-detected language.
    ///
    /// Before locking, `required` consecutive matching detections lock the language.
    /// After locking, detections matching the lock clear any pending switch, while
    /// `required` consecutive detections of one different language switch the lock
    /// and report `(old, new)` so the caller can log/broadcast the switch. A single
    /// stray mis-detection never switches (hysteresis against flapping).
    pub fn observe_detailed(&mut self, lang: &str) -> LanguageObservation {
        let code = lang.trim().to_ascii_lowercase();
        if code.is_empty() || code == "auto" {
            return LanguageObservation {
                locked: self.locked.clone(),
                switched: None,
            };
        }
        if self.locked.as_deref() == Some(code.as_str()) {
            self.history.clear();
            return LanguageObservation {
                locked: self.locked.clone(),
                switched: None,
            };
        }
        if self.history.len() == self.required {
            self.history.pop_front();
        }
        self.history.push_back(code.clone());
        let mut switched = None;
        if self.history.len() == self.required && self.history.iter().all(|x| x == &code) {
            if let Some(old) = self.locked.take() {
                switched = Some((old, code.clone()));
            }
            self.locked = Some(code);
            self.history.clear();
        }
        LanguageObservation {
            locked: self.locked.clone(),
            switched,
        }
    }
}

/// Simple bounded LRU cache for instant 0ms translation of repeated subtitle phrases.
#[derive(Debug)]
pub struct LruTranslationCache {
    cap: usize,
    map: HashMap<String, String>,
    order: VecDeque<String>,
}

impl LruTranslationCache {
    pub fn new(cap: usize) -> Self {
        Self {
            cap: cap.max(16),
            map: HashMap::new(),
            order: VecDeque::new(),
        }
    }

    pub fn get(&mut self, key: &str) -> Option<String> {
        let val = self.map.get(key)?.clone();
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
        Some(val)
    }

    pub fn put(&mut self, key: String, value: String) {
        if self.map.contains_key(&key) {
            if let Some(pos) = self.order.iter().position(|k| k == &key) {
                self.order.remove(pos);
            }
        } else if self.map.len() >= self.cap {
            if let Some(oldest) = self.order.pop_front() {
                self.map.remove(&oldest);
            }
        }
        self.order.push_back(key.clone());
        self.map.insert(key, value);
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.order.clear();
    }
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
        // Regression: underscore boundary, Google, Groq, Deepgram Token, x-api-key
        let extra = redact_secrets(
            "ERR_sk-proj-SECRETKEY1234567890_x AIzaSyA123456789012345678901234567890 gsk_1234567890abcdefghijklmnop Authorization: Token dg_secret_123456789 x-api-key: anthropic_secret_98765",
        );
        assert!(!extra.contains("SECRETKEY1234567890"));
        assert!(!extra.contains("AIzaSyA1234"));
        assert!(!extra.contains("gsk_123456"));
        assert!(!extra.contains("dg_secret_123456789"));
        assert!(!extra.contains("anthropic_secret_98765"));

        let huge = format!("ERR_sk-proj-SECRET999999999999 {}", "X".repeat(200_000));
        let capped = redact_and_truncate(&huge, 128);
        assert!(!capped.contains("SECRET999999999999"));
        assert!(capped.ends_with("…[truncated]"));
        assert!(capped.chars().count() < 200);
    }

    #[test]
    fn local_agreement_handles_word1_revision_without_duplication() {
        let mut hb = HypothesisBuffer::new();
        assert!(hb.insert(&tokenize("I think we should go")).is_empty());
        let c1 = hb.insert(&tokenize("I think we should leave"));
        assert_eq!(detokenize(&c1), "I think we should");
        let c2 = hb.insert(&tokenize("We think we should leave now"));
        let tail = hb.flush();
        let combined = format!("{} {} {}", detokenize(&c1), detokenize(&c2), detokenize(&tail));
        assert_eq!(combined.matches("think").count(), 1, "duplicated: {combined}");
        assert_eq!(hb.confirmed_text(), "I think we should leave now");
    }

    #[test]
    fn repetition_loop_stays_fast_on_huge_text() {
        let big = "abcdefghijklmnop".repeat(2_000);
        assert!(detect_repetition_loop(&big));
        let non_rep: String = (0..30_000)
            .map(|i| (b'a' + (((i * 37 + 13) ^ (i >> 3)) % 26) as u8) as char)
            .collect();
        let t0 = std::time::Instant::now();
        assert!(!detect_repetition_loop(&non_rep));
        assert!(t0.elapsed().as_millis() < 15);
    }

    #[test]
    fn hallucination_noise_repetition_and_lru_cache_work() {
        assert_eq!(
            classify_asr_segment("Thank you for watching!", 1.2),
            Err(FilterRejectReason::Hallucination)
        );
        assert_eq!(
            classify_asr_segment("谢谢观看。", 1.0),
            Err(FilterRejectReason::Hallucination)
        );
        assert_eq!(
            classify_asr_segment("[Music]", 2.0),
            Err(FilterRejectReason::Hallucination)
        );
        assert_eq!(
            classify_asr_segment("ok", 3.5),
            Err(FilterRejectReason::Noise)
        );
        assert!(detect_repetition_loop("hello world hello world hello world "));
        assert_eq!(classify_asr_segment("开放时间早上9点至下午5点。", 2.1), Ok(()));

        let mut lock = LanguageConsensusLock::new(2);
        assert_eq!(lock.observe("zh"), None);
        assert_eq!(lock.observe("zh"), Some("zh"));
        assert_eq!(lock.observe("en"), Some("zh"));
        lock.reset();
        assert_eq!(lock.locked(), None);

        // Mid-session language switch: two consecutive different detections re-lock.
        let mut lock = LanguageConsensusLock::new(2);
        assert_eq!(lock.observe("zh"), None);
        assert_eq!(lock.observe("zh"), Some("zh"));
        // One stray mis-detection must not switch (hysteresis).
        let obs = lock.observe_detailed("ja");
        assert_eq!(obs.locked.as_deref(), Some("zh"));
        assert_eq!(obs.switched, None);
        // A matching detection clears the pending switch.
        assert_eq!(lock.observe("zh"), Some("zh"));
        assert_eq!(lock.observe_detailed("ja").switched, None);
        // Second consecutive ja switches and reports old -> new.
        let obs = lock.observe_detailed("ja");
        assert_eq!(obs.locked.as_deref(), Some("ja"));
        assert_eq!(obs.switched, Some(("zh".to_string(), "ja".to_string())));
        // Empty/auto detections never disturb the lock.
        assert_eq!(lock.observe("auto"), Some("ja"));
        assert_eq!(lock.observe(""), Some("ja"));
        // Switching back works the same way.
        assert_eq!(lock.observe("en"), Some("ja"));
        let obs = lock.observe_detailed("EN");
        assert_eq!(obs.switched, Some(("ja".to_string(), "en".to_string())));

        let mut cache = LruTranslationCache::new(16);
        cache.put("zh->en:你好".into(), "Hello".into());
        assert_eq!(cache.get("zh->en:你好").as_deref(), Some("Hello"));
    }
}
