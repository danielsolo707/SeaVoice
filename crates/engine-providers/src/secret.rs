//! Secret redaction, URL/header scrubbing, and key hints.
//! Ported and adapted from opencode's `packages/ai-rs/crates/opencode-ai/src/secret.rs`.

use regex::Regex;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fmt;
use std::sync::{Arc, OnceLock};

pub const REDACTED: &str = "<redacted>";

pub fn is_sensitive_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "authorization"
            | "proxy-authorization"
            | "cookie"
            | "set-cookie"
            | "x-api-key"
            | "x-goog-api-key"
            | "api-key"
            | "xi-api-key"
            | "cf-aig-authorization"
            | "x-amz-security-token"
            | "x-auth-token"
            | "x-access-token"
            | "x-seavoice-token"
    ) || lower.ends_with("-api-key")
        || lower.ends_with("-authorization")
}

pub fn is_sensitive_query_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        lower.as_str(),
        "key"
            | "api_key"
            | "api-key"
            | "apikey"
            | "x-goog-api-key"
            | "x-api-key"
            | "xi-api-key"
            | "token"
            | "access_token"
            | "access-token"
            | "refresh_token"
            | "refresh-token"
            | "auth"
            | "auth_token"
            | "auth-token"
            | "secret"
            | "client_secret"
            | "client-secret"
            | "signature"
            | "sig"
            | "x-amz-signature"
            | "x-amz-security-token"
            | "x-amz-credential"
    ) || lower.ends_with("_api_key")
        || lower.ends_with("-api-key")
}

pub fn redact_url(raw: &str) -> Cow<'_, str> {
    let (before_frag, frag) = match raw.find('#') {
        Some(idx) => (&raw[..idx], &raw[idx..]),
        None => (raw, ""),
    };
    let (base, query) = match before_frag.find('?') {
        Some(idx) => (&before_frag[..idx], Some(&before_frag[idx + 1..])),
        None => (before_frag, None),
    };

    let redacted_base: Cow<'_, str> = match base.find("://") {
        Some(scheme_end) => {
            let after_scheme = scheme_end + 3;
            let auth_end = base[after_scheme..]
                .find('/')
                .map_or(base.len(), |offset| after_scheme + offset);
            let authority = &base[after_scheme..auth_end];
            match authority.rfind('@') {
                Some(at) => {
                    let mut out = String::with_capacity(base.len());
                    out.push_str(&base[..after_scheme]);
                    out.push_str(REDACTED);
                    out.push_str(&authority[at..]);
                    out.push_str(&base[auth_end..]);
                    Cow::Owned(out)
                }
                None => Cow::Borrowed(base),
            }
        }
        None => Cow::Borrowed(base),
    };

    let needs_query_redaction = query.is_some_and(|q| {
        q.split('&')
            .filter_map(|pair| pair.split_once('='))
            .any(|(key, _)| is_sensitive_query_param(key))
    });

    if matches!(redacted_base, Cow::Borrowed(_)) && !needs_query_redaction {
        return Cow::Borrowed(raw);
    }

    let mut out = String::with_capacity(raw.len());
    out.push_str(&redacted_base);
    if let Some(q) = query {
        out.push('?');
        for (idx, pair) in q.split('&').enumerate() {
            if idx > 0 {
                out.push('&');
            }
            match pair.split_once('=') {
                Some((key, _)) if is_sensitive_query_param(key) => {
                    out.push_str(key);
                    out.push('=');
                    out.push_str(REDACTED);
                }
                _ => out.push_str(pair),
            }
        }
    }
    out.push_str(frag);
    Cow::Owned(out)
}

/// Scrub API keys, provider tokens, JWTs, AWS access keys, and URL credentials from text.
pub fn redact_text(input: &str) -> String {
    static RE_JWT: OnceLock<Regex> = OnceLock::new();
    static RE_SK_ANT: OnceLock<Regex> = OnceLock::new();
    static RE_HF: OnceLock<Regex> = OnceLock::new();
    static RE_AKIA: OnceLock<Regex> = OnceLock::new();
    static RE_QUERY_KEY: OnceLock<Regex> = OnceLock::new();
    static RE_XI: OnceLock<Regex> = OnceLock::new();

    let base = engine_core::redact_secrets(input);
    let jwt = RE_JWT.get_or_init(|| {
        Regex::new(r"\beyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{8,}\b").unwrap()
    });
    let sk_ant =
        RE_SK_ANT.get_or_init(|| Regex::new(r"(?i)(^|[^A-Za-z0-9])sk-ant-[A-Za-z0-9_-]{8,}").unwrap());
    let hf = RE_HF.get_or_init(|| Regex::new(r"(^|[^A-Za-z0-9])hf_[A-Za-z0-9]{16,}").unwrap());
    let akia = RE_AKIA.get_or_init(|| Regex::new(r"\b(AKIA|ASIA)[0-9A-Z]{16}\b").unwrap());
    let xi = RE_XI.get_or_init(|| Regex::new(r#"(?i)(xi-api-key["']?\s*[:=]\s*["']?)[A-Za-z0-9._~+/=-]{8,}"#).unwrap());
    let qk = RE_QUERY_KEY.get_or_init(|| {
        Regex::new(r#"(?i)([?&](?:api_?key|key|token|access_token|secret)=)[^&\s#"']+"#).unwrap()
    });

    let s1 = sk_ant.replace_all(&base, "${1}sk-ant-***");
    let s2 = hf.replace_all(&s1, "${1}hf_***");
    let s3 = akia.replace_all(&s2, "${1}***");
    let s4 = xi.replace_all(&s3, "${1}***");
    let s5 = qk.replace_all(&s4, "${1}<redacted>");
    jwt.replace_all(&s5, "<jwt-redacted>").into_owned()
}

pub fn redact_and_truncate(input: &str, max_chars: usize) -> String {
    let scan_limit = max_chars.max(1).saturating_mul(4).max(16_384);
    let was_huge = input.chars().count() > scan_limit;
    let slice = match input.char_indices().nth(scan_limit) {
        Some((idx, _)) => &input[..idx],
        None => input,
    };
    let clean = redact_text(slice);
    if clean.chars().count() <= max_chars && !was_huge {
        return clean;
    }
    let cut = clean
        .char_indices()
        .nth(max_chars)
        .map(|(i, _)| i)
        .unwrap_or(clean.len());
    format!("{}…[truncated]", &clean[..cut])
}

/// Produce a non-sensitive masked display hint for a stored credential (e.g. `sk-••••a9f2`).
pub fn key_hint(secret: &str) -> String {
    let trimmed = secret.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 8 {
        return "••••".into();
    }
    let prefix_len = if trimmed.starts_with("sk-ant-") {
        7
    } else if trimmed.starts_with("sk-") || trimmed.starts_with("hf_") {
        3
    } else if trimmed.starts_with("gsk_") || trimmed.starts_with("AIza") {
        4
    } else {
        3
    };
    let prefix: String = chars[..prefix_len.min(chars.len())].iter().collect();
    let suffix: String = chars[chars.len().saturating_sub(4)..].iter().collect();
    format!("{prefix}••••{suffix}")
}

/// Mask a map of headers for debug printing.
pub fn redact_headers_map(headers: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    headers
        .iter()
        .map(|(k, v)| {
            let val = if is_sensitive_header(k) {
                REDACTED.to_string()
            } else {
                v.clone()
            };
            (k.clone(), val)
        })
        .collect()
}

/// A credential value that never prints or serializes itself.
#[derive(Clone, PartialEq, Eq)]
pub struct Secret(Arc<str>);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(Arc::from(value.into()))
    }

    pub fn expose(&self) -> &str {
        &self.0
    }

    pub fn is_empty(&self) -> bool {
        self.0.trim().is_empty()
    }

    pub fn is_placeholder(&self) -> bool {
        self.0.as_ref() == REDACTED
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(REDACTED)
    }
}

impl<'de> Deserialize<'de> for Secret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        String::deserialize(deserializer).map(Self::new)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn secret_never_leaks_and_hints_safely() {
        let s = Secret::new("sk-ant-api03-abcdefghijklmnopqrst1234");
        assert_eq!(format!("{s}"), REDACTED);
        assert_eq!(format!("{s:?}"), REDACTED);
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"<redacted>\"");
        assert_eq!(key_hint("sk-ant-api03-abcdefghijklmnopqrst1234"), "sk-ant-••••1234");
        assert_eq!(key_hint("short"), "••••");
        assert_eq!(
            redact_url("https://user:pass@api.example.com/v1?key=abc&foo=1#frag"),
            "https://<redacted>@api.example.com/v1?key=<redacted>&foo=1#frag"
        );
        assert!(!redact_text("err eyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.abcdefghij").contains("eyJ"));
        assert!(!redact_text("AWS AKIAIOSFODNN7EXAMPLE failed").contains("IOSFODNN7EXAMPLE"));
    }
}
