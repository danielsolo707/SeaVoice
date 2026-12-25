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

pub const AUTO_MAX_MIN_SEC: f32 = 4.0;
pub const AUTO_MAX_MAX_SEC: f32 = 10.0;
pub const AUTO_MAX_CONTINUOUS_SEC: f32 = 6.5;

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
            6.5f32.clamp(AUTO_MAX_MIN_SEC, AUTO_MAX_MAX_SEC)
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
/// Uses length-ratio guarding + token overlap / character-trigram similarity so:
/// - A long user reply starting with a short acknowledgement ("yeah right, let's ship tomorrow") is KEPT
/// - A 1-char ASR typo ("Welcom to the meeting everyon") is still caught as mic echo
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
    let mic_trigrams = char_trigrams(&norm_mic);
    let mic_word_count = tokenize(mic_text).len();

    recent_them_turns.iter().rev().any(|t| {
        if t.channel != SpeakerChannel::Them || (mic_ts - t.ts_sec).abs() > echo_window_sec {
            return false;
        }
        let norm_them = normalize_token(&t.text);
        if norm_them.is_empty() {
            return false;
        }
        let them_word_count = tokenize(&t.text).len();
        // If user spoke significantly more than the system turn, it's a real reply, not bleed.
        if mic_word_count >= 5 && mic_word_count > them_word_count.saturating_mul(2) {
            return false;
        }
        if norm_mic == norm_them {
            return true;
        }
        let len_ratio = (norm_mic.chars().count().min(norm_them.chars().count()) as f32)
            / (norm_mic.chars().count().max(norm_them.chars().count()) as f32);
        if len_ratio >= 0.65 && (norm_them.contains(&norm_mic) || norm_mic.contains(&norm_them)) {
            return true;
        }
        let them_trigrams = char_trigrams(&norm_them);
        if mic_trigrams.is_empty() || them_trigrams.is_empty() {
            return false;
        }
        let inter = mic_trigrams.iter().filter(|g| them_trigrams.contains(*g)).count();
        let union = mic_trigrams.len() + them_trigrams.len() - inter;
        union > 0 && (inter as f32 / union as f32) >= 0.58
    })
}

fn char_trigrams(s: &str) -> std::collections::HashSet<(char, char, char)> {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() < 3 {
        return std::collections::HashSet::new();
    }
    chars
        .windows(3)
        .map(|w| (w[0], w[1], w[2]))
        .collect()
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
    // English YouTube / broadcast spam (normal "thank you" stays allowed on active speech)
    "thank you for watching",
    "thanks for watching",
    "please subscribe",
    "like and subscribe",
    "subscribe",
    "subtitles by",
    "thanks for listening",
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
    // Japanese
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
    // Match a single pure sound/stage tag like `[Music]` without dropping `[Music] Let's go [now]`.
    let bracket = RE_BRACKET.get_or_init(|| Regex::new(r"^\[[^\[\]]+\]\.?$").unwrap());
    let music = RE_MUSIC.get_or_init(|| Regex::new(r"^[♪♫\s]+$").unwrap());
    let url = RE_URL.get_or_init(|| Regex::new(r"(?i)^(www\.|https?:)").unwrap());
    if bracket.is_match(&raw) || music.is_match(&raw) || url.is_match(&raw) {
        return true;
    }
    // Raise repeated-char threshold from 5 to 8 so expressive dialogue ("Noooooo!", "هههههه", "عاااااالی") survives.
    if has_repeated_chars(&raw, 8) || detect_repetition_loop(&raw) {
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

/// True O(1) bounded LRU cache using an arena doubly-linked list + HashMap
/// (zero `VecDeque::position` linear scans, zero extra crate dependencies).
#[derive(Debug)]
struct LruNode {
    key: String,
    value: String,
    prev: Option<usize>,
    next: Option<usize>,
}

#[derive(Debug)]
pub struct LruTranslationCache {
    cap: usize,
    map: HashMap<String, usize>,
    nodes: Vec<Option<LruNode>>,
    free: Vec<usize>,
    head: Option<usize>, // least recently used
    tail: Option<usize>, // most recently used
}

impl LruTranslationCache {
    pub fn new(cap: usize) -> Self {
        let cap = cap.max(16);
        Self {
            cap,
            map: HashMap::with_capacity(cap),
            nodes: Vec::with_capacity(cap),
            free: Vec::new(),
            head: None,
            tail: None,
        }
    }

    fn unlink(&mut self, idx: usize) {
        let (prev, next) = {
            let n = self.nodes[idx].as_ref().expect("lru node exists");
            (n.prev, n.next)
        };
        match prev {
            Some(p) => self.nodes[p].as_mut().unwrap().next = next,
            None => self.head = next,
        }
        match next {
            Some(nx) => self.nodes[nx].as_mut().unwrap().prev = prev,
            None => self.tail = prev,
        }
        let n = self.nodes[idx].as_mut().unwrap();
        n.prev = None;
        n.next = None;
    }

    fn push_tail(&mut self, idx: usize) {
        let old_tail = self.tail;
        if let Some(n) = self.nodes[idx].as_mut() {
            n.prev = old_tail;
            n.next = None;
        }
        match old_tail {
            Some(t) => self.nodes[t].as_mut().unwrap().next = Some(idx),
            None => self.head = Some(idx),
        }
        self.tail = Some(idx);
    }

    fn move_to_tail(&mut self, idx: usize) {
        if self.tail == Some(idx) {
            return;
        }
        self.unlink(idx);
        self.push_tail(idx);
    }

    pub fn get(&mut self, key: &str) -> Option<String> {
        let idx = *self.map.get(key)?;
        self.move_to_tail(idx);
        self.nodes[idx].as_ref().map(|n| n.value.clone())
    }

    pub fn put(&mut self, key: String, value: String) {
        if let Some(&idx) = self.map.get(&key) {
            if let Some(n) = self.nodes[idx].as_mut() {
                n.value = value;
            }
            self.move_to_tail(idx);
            return;
        }
        if self.map.len() >= self.cap {
            if let Some(oldest) = self.head {
                self.unlink(oldest);
                if let Some(node) = self.nodes[oldest].take() {
                    self.map.remove(&node.key);
                }
                self.free.push(oldest);
            }
        }
        let idx = if let Some(slot) = self.free.pop() {
            self.nodes[slot] = Some(LruNode {
                key: key.clone(),
                value,
                prev: None,
                next: None,
            });
            slot
        } else {
            let slot = self.nodes.len();
            self.nodes.push(Some(LruNode {
                key: key.clone(),
                value,
                prev: None,
                next: None,
            }));
            slot
        };
        self.map.insert(key, idx);
        self.push_tail(idx);
    }

    pub fn clear(&mut self) {
        self.map.clear();
        self.nodes.clear();
        self.free.clear();
        self.head = None;
        self.tail = None;
    }
}

// ── Cross-segment overlap + target-script guards ──

/// True when `text` contains any CJK ideograph / kana / hangul character.
pub fn contains_cjk(text: &str) -> bool {
    text.chars().any(is_cjk)
}

/// Number of CJK ideograph / kana / hangul characters in `text`.
pub fn count_cjk(text: &str) -> usize {
    text.chars().filter(|c| is_cjk(*c)).count()
}

/// True for language codes whose subtitles are legitimately written in CJK script.
pub fn is_cjk_lang(code: &str) -> bool {
    let c = code.trim().to_ascii_lowercase();
    let base = c.split(['-', '_']).next().unwrap_or("");
    matches!(base, "zh" | "ja" | "ko" | "yue" | "wuu" | "cmn" | "chinese" | "japanese" | "korean" | "cantonese")
}

/// True when `text` contains any Japanese Hiragana or Katakana character.
pub fn has_kana(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '\u{3040}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}'))
}

fn lang_base_code(code: &str) -> String {
    code.trim()
        .to_ascii_lowercase()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_string()
}

fn normalize_lang_key(code: &str) -> &str {
    match code {
        "zh" | "cmn" | "yue" | "wuu" | "chinese" | "cantonese" => "zh",
        "ja" | "japanese" => "ja",
        "ko" | "korean" => "ko",
        "en" | "english" => "en",
        "de" | "german" => "de",
        "fa" | "persian" | "farsi" => "fa",
        other => other,
    }
}

/// Detects untranslated or source-script-leaking outputs across non-CJK AND CJK targets:
/// - Empty output
/// - CJK ideographs leaked into non-CJK targets (e.g. `zh` -> `en`/`de`/`fa`)
/// - Pure Chinese echoed for Japanese (`ja` with >= 6 CJK chars and zero kana)
/// - Verbatim source echo (ignoring whitespace/punctuation, >= 8 chars) when src != tgt
pub fn translation_looks_untranslated(
    source_lang: &str,
    target_lang: &str,
    source: &str,
    translation: &str,
) -> bool {
    let tr = translation.trim();
    if tr.is_empty() {
        return true;
    }
    let src_b = lang_base_code(source_lang);
    let tgt_b = lang_base_code(target_lang);
    let src_k = normalize_lang_key(&src_b);
    let tgt_k = normalize_lang_key(&tgt_b);
    if !tgt_k.is_empty() && !src_k.is_empty() && src_k == tgt_k {
        return false;
    }
    if translation_leaks_cjk(target_lang, tr) {
        return true;
    }
    if tgt_k == "ja" && count_cjk(source) >= 6 && count_cjk(tr) >= 6 && !has_kana(tr) {
        return true;
    }
    let src_norm: String = source
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    let tr_norm: String = tr
        .chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(|c| c.to_lowercase())
        .collect();
    if src_norm.chars().count() >= 8 && src_norm == tr_norm {
        return true;
    }
    false
}

/// Detects a translation that leaked the CJK source script into a non-CJK target
/// (e.g. a small local model answering in Chinese, or `"You enjoy it but don't承认"`).
pub fn translation_leaks_cjk(target_lang: &str, translation: &str) -> bool {
    !target_lang.trim().is_empty() && !is_cjk_lang(target_lang) && contains_cjk(translation)
}

fn is_overlap_char(c: char) -> bool {
    c.is_alphanumeric()
}

/// Remove text duplicated across two *adjacent* ASR segments: the tail of `prev`
/// repeated at the head of `next` (e.g. `"…你确实是"` + `"你确实是我们几个里最骚的"`).
///
/// Conservative by design: the overlap must be at least 4 CJK characters or at
/// least 2 whole words (and 6+ letters) for spaced scripts, and `next` must keep
/// at least 2 letters of new content. Returns the trimmed `next`, or `None` when
/// nothing should be removed.
pub fn strip_cross_segment_overlap(prev: &str, next: &str) -> Option<String> {
    let norm = |c: char| c.to_lowercase().next().unwrap_or(c);
    let prev_chars: Vec<char> = prev.chars().filter(|c| is_overlap_char(*c)).map(norm).collect();
    // (normalized char, byte offset just past it in `next`)
    let next_chars: Vec<(char, usize)> = next
        .char_indices()
        .filter(|(_, c)| is_overlap_char(*c))
        .map(|(i, c)| (norm(c), i + c.len_utf8()))
        .collect();
    if prev_chars.len() < 2 || next_chars.len() < 4 {
        return None;
    }
    let max_k = prev_chars.len().min(next_chars.len() - 2);
    let mut found: Option<usize> = None;
    for k in (2..=max_k).rev() {
        let tail = &prev_chars[prev_chars.len() - k..];
        if tail.iter().zip(next_chars[..k].iter()).all(|(a, (b, _))| a == b) {
            found = Some(k);
            break;
        }
    }
    let k = found?;
    let overlap: String = prev_chars[prev_chars.len() - k..].iter().collect();
    let cut = next_chars[k - 1].1;
    if contains_cjk(&overlap) {
        if overlap.chars().filter(|c| is_cjk(*c)).count() < 4 {
            return None;
        }
    } else {
        // Spaced scripts: the overlap must cover whole words on both sides.
        if k < 6 {
            return None;
        }
        let prev_ok = {
            // char right before the overlap in `prev` must not be a letter
            let mut seen = 0usize;
            let mut boundary_ok = true;
            for c in prev.chars().rev() {
                if is_overlap_char(c) {
                    if seen == k {
                        boundary_ok = false;
                        break;
                    }
                    seen += 1;
                } else if seen == k {
                    break;
                }
            }
            boundary_ok
        };
        let next_ok = next[cut..].chars().next().map(|c| !is_overlap_char(c)).unwrap_or(true);
        let words = next[..cut].split_whitespace().count();
        if !prev_ok || !next_ok || words < 2 {
            return None;
        }
    }
    let rest = next[cut..]
        .trim_start_matches(|c: char| c.is_whitespace() || (!is_overlap_char(c) && !matches!(c, '(' | '"' | '“' | '«')))
        .trim_end();
    if rest.chars().filter(|c| is_overlap_char(*c)).count() < 2 {
        return None;
    }
    Some(rest.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strips_cjk_tail_repeated_at_next_head() {
        assert_eq!(
            strip_cross_segment_overlap("老三，别急着发火，你确实是", "你确实是我们几个里最骚的，确实。").as_deref(),
            Some("我们几个里最骚的，确实。")
        );
        assert_eq!(
            strip_cross_segment_overlap("什么事儿？永远是最后来。张颂，你清楚，", "张颂，你清楚，迟来的正义不是正义，所以。").as_deref(),
            Some("迟来的正义不是正义，所以。")
        );
        assert_eq!(
            strip_cross_segment_overlap("你爽完了就不认账。野果短句", "野果短句，专治没兴趣。三分钟包入戏。").as_deref(),
            Some("专治没兴趣。三分钟包入戏。")
        );
    }

    #[test]
    fn keeps_short_or_unrelated_or_fully_duplicated_segments() {
        // 1-2 char overlaps are too ambiguous ("大" + "大姐…").
        assert_eq!(strip_cross_segment_overlap("送他们进去吧，连名上诉。大", "大姐，你好帅"), None);
        assert_eq!(strip_cross_segment_overlap("行了，住手吧。", "给执法同志面子。"), None);
        // 3-char CJK matches can be the head of a longer word ("什么事" vs "什么事儿").
        assert_eq!(
            strip_cross_segment_overlap("难道我不能救人？你们警察能办成什么事？", "什么事儿？永远是最后来。张颂，你清楚，"),
            None
        );
        // Nothing new would remain -> leave it to the caller.
        assert_eq!(strip_cross_segment_overlap("三分钟包入戏。", "三分钟包入戏。"), None);
    }

    #[test]
    fn strips_spaced_script_overlap_only_on_word_boundaries() {
        assert_eq!(
            strip_cross_segment_overlap("I told you that we should", "we should leave right now.").as_deref(),
            Some("leave right now.")
        );
        // "ten" is part of "often" -> not a word-aligned overlap.
        assert_eq!(strip_cross_segment_overlap("we go there often", "ten people came"), None);
        // single word is not enough
        assert_eq!(strip_cross_segment_overlap("come here quickly", "quickly please hurry"), None);
    }

    #[test]
    fn detects_cjk_leak_into_non_cjk_target() {
        assert!(translation_leaks_cjk("en", "You enjoy it but don't承认."));
        assert!(translation_leaks_cjk("en", "算是及时处理了，回去涂点药就好了。"));
        assert!(translation_leaks_cjk("fa", "少废话。 امشب"));
        assert!(!translation_leaks_cjk("en", "Zhang Song, you should know."));
        assert!(!translation_leaks_cjk("ja", "分かった"));
        assert!(!translation_leaks_cjk("zh-CN", "好的"));
        assert_eq!(count_cjk("You enjoy it but don't承认."), 2);
        assert_eq!(count_cjk("plain english"), 0);
        assert_eq!(count_cjk("日本語と한국어"), 7);
    }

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
        assert!(is_likely_mic_echo("Welcom to the meeting everyon", 10.8, &them, 2.0));
        assert!(!is_likely_mic_echo("Thanks for inviting me", 10.8, &them, 2.0));
        let ack = vec![MeetingTurn {
            channel: SpeakerChannel::Them,
            ts_sec: 10.0,
            text: "yeah right".into(),
            translation: None,
        }];
        assert!(!is_likely_mic_echo(
            "yeah right, actually we should ship the patch tomorrow",
            10.8,
            &ack,
            2.5
        ));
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
        // Real dialogue must survive context-aware filter
        assert_eq!(classify_asr_segment("Thank you.", 1.5), Ok(()));
        assert_eq!(classify_asr_segment("谢谢", 1.5), Ok(()));
        assert_eq!(classify_asr_segment("Noooooo!", 1.2), Ok(()));
        assert_eq!(classify_asr_segment("هههههه", 1.5), Ok(()));
        assert_eq!(classify_asr_segment("[Music] Let's run outside [now]", 2.5), Ok(()));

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
        for i in 0..20 {
            cache.put(format!("k{i}"), format!("v{i}"));
        }
        assert!(cache.get("zh->en:你好").is_none());
        assert_eq!(cache.get("k19").as_deref(), Some("v19"));
    }

    #[test]
    fn translation_looks_untranslated_catches_leaks_ja_chinese_and_echoes() {
        assert!(translation_looks_untranslated("zh", "fa", "你好世界", ""));
        assert!(translation_looks_untranslated("zh", "fa", "你好世界", "سلام 世界"));
        assert!(translation_looks_untranslated("zh", "en", "测试", "Testing 测试"));
        // Pure Chinese echoed for Japanese (no Hiragana/Katakana) MUST be flagged!
        assert!(translation_looks_untranslated(
            "zh",
            "ja",
            "昨天晚上我把安装包重新测了一遍",
            "昨天晚上我把安裝包重新測了一遍"
        ));
        // Real Japanese with kana + kanji MUST pass!
        assert!(!translation_looks_untranslated(
            "zh",
            "ja",
            "昨天晚上我把安装包重新测了一遍",
            "昨夜、インストーラーを再テストしました。"
        ));
        // Verbatim echo across non-CJK languages MUST be flagged!
        assert!(translation_looks_untranslated(
            "en",
            "de",
            "Hello world from SeaVoice",
            "hello world from seavoice!"
        ));
        // Same source and target language is allowed.
        assert!(!translation_looks_untranslated(
            "zh",
            "zh",
            "你好世界测试一下",
            "你好世界测试一下"
        ));
    }
}
