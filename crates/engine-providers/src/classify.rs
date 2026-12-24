//! Structured provider failure classification with actionable hints.
//! Ported from opencode's `packages/ai-rs/crates/opencode-ai/src/classify.rs`.

use regex::{Regex, RegexSet};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::sync::OnceLock;
use std::time::Duration;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RateLimitInfo {
    #[serde(default)]
    pub limit: BTreeMap<String, String>,
    #[serde(default)]
    pub remaining: BTreeMap<String, String>,
    #[serde(default)]
    pub reset: BTreeMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ErrorKind {
    RateLimit,
    QuotaExceeded,
    ContextOverflow,
    PayloadTooLarge,
    MediaLimit,
    InvalidReasoning,
    InvalidRequest,
    Authentication,
    ContentFilter,
    ProviderInternal,
    IncompleteStream,
    InvalidOutput,
    Timeout,
    NetworkUnreachable,
    Network,
    CertificateFailure,
    UnresolvedVariable,
    Unknown,
}

impl ErrorKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::RateLimit => "rate-limit",
            Self::QuotaExceeded => "quota-exceeded",
            Self::ContextOverflow => "context-overflow",
            Self::PayloadTooLarge => "payload-too-large",
            Self::MediaLimit => "media-limit",
            Self::InvalidReasoning => "invalid-reasoning",
            Self::InvalidRequest => "invalid-request",
            Self::Authentication => "authentication",
            Self::ContentFilter => "content-filter",
            Self::ProviderInternal => "provider-internal",
            Self::IncompleteStream => "incomplete-stream",
            Self::InvalidOutput => "invalid-output",
            Self::Timeout => "timeout",
            Self::NetworkUnreachable => "network-unreachable",
            Self::Network => "network",
            Self::CertificateFailure => "certificate-failure",
            Self::UnresolvedVariable => "unresolved-variable",
            Self::Unknown => "unknown",
        }
    }

    pub fn is_retryable(&self) -> bool {
        matches!(
            self,
            Self::RateLimit
                | Self::ProviderInternal
                | Self::IncompleteStream
                | Self::Timeout
                | Self::NetworkUnreachable
                | Self::Network
        )
    }

    /// Whether rotating to another account/key on the same provider can resolve this failure.
    pub fn should_rotate_account(&self) -> bool {
        matches!(self, Self::RateLimit | Self::QuotaExceeded)
    }

    /// Whether falling back to the next provider in the chain makes sense.
    pub fn should_failover(&self) -> bool {
        !matches!(self, Self::ContentFilter | Self::UnresolvedVariable)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ClassifiedError {
    pub kind: ErrorKind,
    pub status: Option<u16>,
    pub code: Option<String>,
    pub message: String,
    pub fix_hint: String,
    pub retry_after_ms: Option<u64>,
    pub should_retry_header: Option<bool>,
    pub rate_limit: Option<RateLimitInfo>,
}

impl ClassifiedError {
    pub fn is_retryable(&self) -> bool {
        if self.kind == ErrorKind::CertificateFailure || self.kind == ErrorKind::ContentFilter {
            return false;
        }
        if let Some(hint) = self.should_retry_header {
            return hint;
        }
        self.kind.is_retryable()
    }
}

pub fn actionable_fix_hint(kind: ErrorKind, provider_id: &str) -> String {
    match kind {
        ErrorKind::Authentication => format!(
            "Check or replace the API key for '{provider_id}' in Cloud APIs Vault (ensure it has not expired or been revoked)."
        ),
        ErrorKind::QuotaExceeded => format!(
            "'{provider_id}' reported insufficient credits or plan quota. Top up billing, add a second key, or switch to a free/local model."
        ),
        ErrorKind::RateLimit => format!(
            "'{provider_id}' rate limit hit. Wait for reset, add a backup API key for auto-rotation, or switch to a faster/fallback provider."
        ),
        ErrorKind::ContextOverflow => {
            "Reduce Context Turns in Settings → Live Pipeline or choose a model with a larger context window.".into()
        }
        ErrorKind::PayloadTooLarge => {
            "The audio/text payload exceeded the provider limit. Shorten max speech duration or switch model.".into()
        }
        ErrorKind::MediaLimit => {
            "Too many media inputs were sent to this endpoint.".into()
        }
        ErrorKind::InvalidReasoning => {
            "Switch the model's Reasoning Variant to 'default' or 'none' (this endpoint rejected the thinking parameter).".into()
        }
        ErrorKind::InvalidRequest => format!(
            "'{provider_id}' rejected the request parameters or model ID. Verify the model exists on this endpoint."
        ),
        ErrorKind::ContentFilter => {
            "Provider safety filter blocked this line. Switch to another model or local offline translator if needed.".into()
        }
        ErrorKind::ProviderInternal | ErrorKind::IncompleteStream => format!(
            "'{provider_id}' is temporarily overloaded or dropped the stream. SeaVoice will retry or fail over automatically."
        ),
        ErrorKind::InvalidOutput => {
            "The endpoint returned unexpected JSON. Confirm the Base URL ends at the API root (e.g. /v1).".into()
        }
        ErrorKind::Timeout => {
            "The request timed out. Check network/VPN latency or switch to a faster model/variant.".into()
        }
        ErrorKind::NetworkUnreachable => {
            "Host unreachable (DNS/VPN/offline). Check internet connection or switch to Local AI (LM Studio / Ollama).".into()
        }
        ErrorKind::Network => {
            "Connection dropped. Verify the Base URL and proxy settings.".into()
        }
        ErrorKind::CertificateFailure => {
            "TLS certificate verification failed. Check system clock, VPN/corporate proxy CA, or custom TLS CA path.".into()
        }
        ErrorKind::UnresolvedVariable => format!(
            "Provider '{provider_id}' needs setup variables (region/resource/account ID). Open Connect → Configure to fill them in."
        ),
        ErrorKind::Unknown => format!("Unexpected error from '{provider_id}'. Check Diagnostics for details."),
    }
}

pub fn aws_error_type(value: Option<&str>) -> Option<String> {
    let raw = value?;
    let before_colon = raw.split(':').next().unwrap_or(raw);
    let shape = before_colon.rsplit('#').next().unwrap_or(before_colon);
    (!shape.is_empty()).then(|| shape.to_owned())
}

fn unwrap_error_array(value: &Value) -> Option<&serde_json::Map<String, Value>> {
    let [only] = value.as_array()?.as_slice() else {
        return None;
    };
    only.as_object()?.get("error")?.as_object()
}

pub fn provider_codes_from_str(text: &str) -> Vec<String> {
    let Ok(val) = serde_json::from_str::<Value>(text) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let push_s = |v: Option<&Value>, out: &mut Vec<String>| {
        if let Some(s) = v.and_then(Value::as_str) {
            out.push(s.to_owned());
        }
    };
    if let Some(err) = unwrap_error_array(&val) {
        push_s(err.get("code"), &mut out);
        push_s(err.get("type"), &mut out);
        push_s(err.get("status"), &mut out);
        return out;
    }
    let Some(obj) = val.as_object() else {
        return out;
    };
    push_s(obj.get("code"), &mut out);
    push_s(obj.get("error_type"), &mut out);
    if let Some(s) = obj.get("__type").and_then(Value::as_str) {
        if let Some(shape) = aws_error_type(Some(s)) {
            out.push(shape);
        }
    }
    if let Some(err) = obj.get("error").and_then(Value::as_object) {
        push_s(err.get("code"), &mut out);
        push_s(err.get("type"), &mut out);
        push_s(err.get("status"), &mut out);
        push_s(err.get("error_type"), &mut out);
        if let Some(details) = err.get("details").and_then(Value::as_array) {
            for d in details {
                push_s(d.as_object().and_then(|m| m.get("reason")), &mut out);
            }
        }
    }
    out
}

pub fn provider_error_message(body: &str) -> Option<String> {
    let val: Value = serde_json::from_str(body).ok()?;
    let non_empty = |v: Option<&Value>| {
        v.and_then(Value::as_str)
            .filter(|s| s.chars().any(|c| !c.is_whitespace()))
            .map(str::to_owned)
    };
    if let Some(err) = unwrap_error_array(&val) {
        return non_empty(err.get("message"));
    }
    let obj = val.as_object()?;
    non_empty(obj.get("error").and_then(Value::as_object).and_then(|e| e.get("message")))
        .or_else(|| non_empty(obj.get("error")))
        .or_else(|| non_empty(obj.get("message")))
        .or_else(|| non_empty(obj.get("Message")))
        .or_else(|| non_empty(obj.get("detail")))
        .or_else(|| {
            obj.get("errors")
                .and_then(Value::as_array)
                .and_then(|a| a.first())
                .and_then(Value::as_object)
                .and_then(|e| non_empty(e.get("message")))
        })
}

pub fn parse_retry_after_ms(headers: &BTreeMap<String, String>) -> Option<u64> {
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis().min(u128::from(u64::MAX)) as u64)
        .unwrap_or(0);
    parse_retry_after_ms_at(headers, now_ms)
}

pub fn parse_retry_after_ms_at(headers: &BTreeMap<String, String>, now_epoch_ms: u64) -> Option<u64> {
    if let Some(raw) = headers.get("retry-after-ms") {
        if let Ok(ms) = raw.trim().parse::<f64>() {
            if ms.is_finite() {
                return Some(ms.max(0.0).ceil() as u64);
            }
        }
    }
    if let Some(raw) = headers.get("retry-after") {
        let trimmed = raw.trim();
        if let Ok(secs) = trimmed.parse::<f64>() {
            if secs.is_finite() {
                return Some((secs * 1000.0).max(0.0).ceil() as u64);
            }
        }
        if let Some(target_ms) = parse_http_date_ms(trimmed) {
            return Some(target_ms.saturating_sub(now_epoch_ms));
        }
    }
    None
}

fn parse_http_date_ms(raw: &str) -> Option<u64> {
    let parts: Vec<&str> = raw.split_whitespace().collect();
    let (day, month, year, hms) = match parts.as_slice() {
        [dn, d, mon, y, hms, tz] if dn.ends_with(',') && *tz == "GMT" => {
            (d.parse::<u32>().ok()?, parse_month(mon)?, y.parse::<i64>().ok()?, *hms)
        }
        [dn, dmy, hms, tz] if dn.ends_with(',') && *tz == "GMT" => {
            let mut segs = dmy.split('-');
            let d = segs.next()?.parse::<u32>().ok()?;
            let mon = parse_month(segs.next()?)?;
            let y2 = segs.next()?.parse::<i64>().ok()?;
            let year = if y2 >= 70 { 1900 + y2 } else { 2000 + y2 };
            (d, mon, year, *hms)
        }
        [_, mon, d, hms, y] => {
            (d.parse::<u32>().ok()?, parse_month(mon)?, y.parse::<i64>().ok()?, *hms)
        }
        _ => return None,
    };
    if year < 1970 || day == 0 || day > 31 {
        return None;
    }
    let mut ts = hms.split(':');
    let hour: u64 = ts.next()?.parse().ok()?;
    let minute: u64 = ts.next()?.parse().ok()?;
    let second: u64 = ts.next()?.parse().ok()?;
    if ts.next().is_some() || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400) as u64;
    let m_adj = if month > 2 { month - 3 } else { month + 9 } as u64;
    let doy = (153 * m_adj + 2) / 5 + u64::from(day) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    if days < 0 {
        return None;
    }
    (days as u64)
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second)?
        .checked_mul(1_000)
}

fn parse_month(name: &str) -> Option<u32> {
    match name {
        "Jan" => Some(1), "Feb" => Some(2), "Mar" => Some(3), "Apr" => Some(4),
        "May" => Some(5), "Jun" => Some(6), "Jul" => Some(7), "Aug" => Some(8),
        "Sep" => Some(9), "Oct" => Some(10), "Nov" => Some(11), "Dec" => Some(12),
        _ => None,
    }
}

pub fn parse_rate_limit_details(headers: &BTreeMap<String, String>) -> Option<RateLimitInfo> {
    let mut info = RateLimitInfo::default();
    for (name, value) in headers {
        if let Some(k) = name.strip_prefix("x-ratelimit-limit-") {
            info.limit.insert(k.to_owned(), value.clone());
        } else if let Some(k) = name.strip_prefix("x-ratelimit-remaining-") {
            info.remaining.insert(k.to_owned(), value.clone());
        } else if let Some(k) = name.strip_prefix("x-ratelimit-reset-") {
            info.reset.insert(k.to_owned(), value.clone());
        } else if let Some(rest) = name.strip_prefix("anthropic-ratelimit-") {
            if let Some(k) = rest.strip_suffix("-limit") {
                info.limit.insert(k.to_owned(), value.clone());
            } else if let Some(k) = rest.strip_suffix("-remaining") {
                info.remaining.insert(k.to_owned(), value.clone());
            } else if let Some(k) = rest.strip_suffix("-reset") {
                info.reset.insert(k.to_owned(), value.clone());
            }
        }
    }
    (!info.limit.is_empty() || !info.remaining.is_empty() || !info.reset.is_empty()).then_some(info)
}

pub fn is_certificate_failure(msg: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:ERR_CERT_|ERR_TLS_CERT_|SELF_SIGNED_CERT|UNABLE_TO_VERIFY_LEAF|CERT_HAS_EXPIRED|CERT_REVOKED|HOSTNAME_MISMATCH|UNKNOWN_CA|certificate verify failed|self[ -]signed certificate|invalid peer certificate|unknown issuer)").unwrap()
    })
    .is_match(msg)
}

pub fn is_unreachable_network_error(msg: &str) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)(?:ENOTFOUND|EAI_AGAIN|ENETUNREACH|EHOSTUNREACH|ENETDOWN|failed to lookup address|no such host|dns error|network is unreachable|host unreachable|name or service not known)").unwrap()
    })
    .is_match(msg)
}

/// Classify an HTTP error response from any AI provider.
pub fn classify_http_failure(
    provider_id: &str,
    status: u16,
    raw_body: &str,
    headers: &BTreeMap<String, String>,
) -> ClassifiedError {
    static CONTEXT_SET: OnceLock<RegexSet> = OnceLock::new();
    static OVERFLOW_EXCL: OnceLock<RegexSet> = OnceLock::new();
    static PAYLOAD_SET: OnceLock<RegexSet> = OnceLock::new();
    static AUTH_RE: OnceLock<Regex> = OnceLock::new();
    static QUOTA_RE: OnceLock<Regex> = OnceLock::new();
    static RATE_RE: OnceLock<Regex> = OnceLock::new();
    static CONTENT_RE: OnceLock<Regex> = OnceLock::new();
    static REASONING_RE: OnceLock<Regex> = OnceLock::new();
    static SERVER_RE: OnceLock<Regex> = OnceLock::new();

    let safe_body = crate::secret::redact_and_truncate(raw_body, 2_048);
    let msg = provider_error_message(&safe_body).unwrap_or_else(|| {
        if safe_body.trim().is_empty() {
            format!("HTTP {status}")
        } else {
            safe_body.clone()
        }
    });
    let mut codes = provider_codes_from_str(raw_body);
    if let Some(shape) = aws_error_type(headers.get("x-amzn-errortype").map(String::as_str)) {
        codes.push(shape);
    }
    let primary_code = codes.first().cloned();
    let lower_codes: Vec<String> = codes.iter().map(|c| c.to_ascii_lowercase()).collect();
    let has_code = |n: &str| lower_codes.iter().any(|c| c == n);
    let any_in = |set: &[&str]| lower_codes.iter().any(|c| set.contains(&c.as_str()));

    let ctx_set = CONTEXT_SET.get_or_init(|| {
        RegexSet::new([
            r"(?i)prompt is too long",
            r"(?i)exceeds the context window",
            r"(?i)maximum context length",
            r"(?i)context[_ ]length[_ ]exceeded",
            r"(?i)model_context_window_exceeded",
            r"(?i)too many tokens",
            r"(?i)input is too long",
        ])
        .unwrap()
    });
    let excl = OVERFLOW_EXCL.get_or_init(|| {
        RegexSet::new([r"(?i)rate limit", r"(?i)too many requests", r"(?i)per day"]).unwrap()
    });
    let payload_set = PAYLOAD_SET.get_or_init(|| {
        RegexSet::new([
            r"(?i)request entity too large",
            r"(?i)payload too large",
            r"(?i)request too large",
            r"(?i)body size limit",
        ])
        .unwrap()
    });
    let auth_re = AUTH_RE.get_or_init(|| Regex::new(r"(?i)incorrect api key|invalid api key|unauthorized|invalid_api_key").unwrap());
    let quota_re = QUOTA_RE.get_or_init(|| Regex::new(r"(?i)insufficient[-_\s]?(?:quota|balance)|quota[-_\s]?exceeded|budget exceeded|billing|usage limit|credit").unwrap());
    let rate_re = RATE_RE.get_or_init(|| Regex::new(r"(?i)rate[-_\s]?limit|too[_\s]?many[_\s]?requests|throttl").unwrap());
    let content_re = CONTENT_RE.get_or_init(|| Regex::new(r"(?i)content[-_\s]?(?:policy|filter)|safety system|moderation_blocked|refusal").unwrap());
    let reasoning_re = REASONING_RE.get_or_init(|| Regex::new(r"(?i)reasoning_effort|thinking.*not supported|invalid.*signature.*thinking").unwrap());
    let server_re = SERVER_RE.get_or_init(|| Regex::new(r"(?i)overloaded|at capacity|temporarily unavailable|server is busy|internal error|service unavailable").unwrap());

    let combined = format!("{msg}\n{safe_body}");
    let kind = if status != 429 && payload_set.is_match(&combined) || status == 413 {
        ErrorKind::PayloadTooLarge
    } else if (400..500).contains(&status)
        && (has_code("context_length_exceeded")
            || has_code("model_context_window_exceeded")
            || (status != 429 && !excl.is_match(&combined) && ctx_set.is_match(&combined)))
    {
        ErrorKind::ContextOverflow
    } else if (400..500).contains(&status) && status != 429 && reasoning_re.is_match(&combined) {
        ErrorKind::InvalidReasoning
    } else if any_in(&["content_filter", "moderation_blocked", "safety", "refusal"])
        || ((400..500).contains(&status) && content_re.is_match(&combined))
    {
        ErrorKind::ContentFilter
    } else if status == 402
        || any_in(&["insufficient_quota", "billing_error", "creditlimitexceeded", "budgetlimiterror"])
        || (status == 429 && quota_re.is_match(&combined))
    {
        ErrorKind::QuotaExceeded
    } else if matches!(status, 401 | 403)
        || any_in(&["authentication_error", "permission_error", "api_key_invalid"])
        || (status == 400 && auth_re.is_match(&combined))
    {
        ErrorKind::Authentication
    } else if status == 429
        || lower_codes.iter().any(|c| c.contains("rate_limit") || c == "throttlingexception")
        || rate_re.is_match(&combined)
    {
        ErrorKind::RateLimit
    } else if matches!(status, 408 | 409) || status >= 500 || server_re.is_match(&combined) {
        ErrorKind::ProviderInternal
    } else if (400..500).contains(&status) {
        ErrorKind::InvalidRequest
    } else {
        ErrorKind::Unknown
    };

    let should_retry_header = headers.get("x-should-retry").and_then(|v| match v.trim() {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    });

    ClassifiedError {
        kind,
        status: Some(status),
        code: primary_code,
        message: msg,
        fix_hint: actionable_fix_hint(kind, provider_id),
        retry_after_ms: parse_retry_after_ms(headers),
        should_retry_header,
        rate_limit: parse_rate_limit_details(headers),
    }
}

/// Classify a transport / reqwest error message (DNS, TLS, timeout, refused, etc.).
pub fn classify_transport_error(provider_id: &str, err: &str, timed_out: bool) -> ClassifiedError {
    let safe = crate::secret::redact_and_truncate(err, 1_024);
    let kind = if is_certificate_failure(&safe) {
        ErrorKind::CertificateFailure
    } else if timed_out || safe.to_ascii_lowercase().contains("timed out") {
        ErrorKind::Timeout
    } else if is_unreachable_network_error(&safe) {
        ErrorKind::NetworkUnreachable
    } else {
        ErrorKind::Network
    };
    ClassifiedError {
        kind,
        status: None,
        code: None,
        message: safe,
        fix_hint: actionable_fix_hint(kind, provider_id),
        retry_after_ms: None,
        should_retry_header: None,
        rate_limit: None,
    }
}

pub fn headers_to_btree(headers: &reqwest::header::HeaderMap) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for (k, v) in headers {
        if let Ok(s) = v.to_str() {
            map.insert(k.as_str().to_ascii_lowercase(), s.to_owned());
        }
    }
    map
}

pub fn retry_after_duration(err: &ClassifiedError, cap: Duration) -> Option<Duration> {
    err.retry_after_ms
        .map(|ms| Duration::from_millis(ms).min(cap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_rate_limit_quota_auth_cert_and_http_date() {
        let mut h = BTreeMap::new();
        h.insert("retry-after".into(), "2.5".into());
        h.insert("x-ratelimit-remaining-requests".into(), "0".into());
        h.insert("x-should-retry".into(), "true".into());
        let rl = classify_http_failure(
            "openai",
            429,
            r#"{"error":{"message":"Slow down","code":"rate_limit_exceeded"}}"#,
            &h,
        );
        assert_eq!(rl.kind, ErrorKind::RateLimit);
        assert_eq!(rl.retry_after_ms, Some(2500));
        assert!(rl.is_retryable());
        assert!(rl.kind.should_rotate_account());

        let quota = classify_http_failure(
            "openai",
            429,
            r#"{"error":{"message":"Insufficient quota","code":"insufficient_quota"}}"#,
            &BTreeMap::new(),
        );
        assert_eq!(quota.kind, ErrorKind::QuotaExceeded);
        assert!(!quota.is_retryable());

        let auth = classify_http_failure("anthropic", 401, r#"{"error":{"type":"authentication_error","message":"bad key"}}"#, &BTreeMap::new());
        assert_eq!(auth.kind, ErrorKind::Authentication);

        let cert = classify_transport_error("openai", "tls: self signed certificate in chain", false);
        assert_eq!(cert.kind, ErrorKind::CertificateFailure);
        assert!(!cert.is_retryable());

        let mut hd = BTreeMap::new();
        hd.insert("retry-after".into(), "Wed, 21 Oct 2026 07:28:05 GMT".into());
        let now = parse_http_date_ms("Wed, 21 Oct 2026 07:28:00 GMT").unwrap();
        assert_eq!(parse_retry_after_ms_at(&hd, now), Some(5_000));
    }
}
