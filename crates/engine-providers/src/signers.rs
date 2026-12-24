//! Request signers & attribution helpers:
//! - Pure-Rust AWS SigV4 (HMAC-SHA256 using `sha2`, zero extra dependencies) for Amazon Bedrock
//! - Google Vertex ADC / Express Key helper
//! - OpenRouter / gateway attribution headers (`HTTP-Referer`, `X-Title`)

use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use url::Url;

fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> [u8; 32] {
    const BLOCK: usize = 64;
    let mut k_pad = [0u8; BLOCK];
    if key.len() > BLOCK {
        let digest = Sha256::digest(key);
        k_pad[..32].copy_from_slice(&digest);
    } else {
        k_pad[..key.len()].copy_from_slice(key);
    }
    let mut ipad = [0x36u8; BLOCK];
    let mut opad = [0x5cu8; BLOCK];
    for i in 0..BLOCK {
        ipad[i] ^= k_pad[i];
        opad[i] ^= k_pad[i];
    }
    let mut inner = Sha256::new();
    inner.update(ipad);
    inner.update(data);
    let inner_hash = inner.finalize();

    let mut outer = Sha256::new();
    outer.update(opad);
    outer.update(inner_hash);
    outer.finalize().into()
}

fn uri_encode_segment(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn format_amz_dates(epoch_secs: u64) -> (String, String) {
    let days = (epoch_secs / 86_400) as i64;
    let rem = epoch_secs % 86_400;
    let hour = rem / 3_600;
    let min = (rem % 3_600) / 60;
    let sec = rem % 60;
    // Civil date from days since 1970-01-01 (Howard Hinnant algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    let date = format!("{year:04}{m:02}{d:02}");
    let datetime = format!("{date}T{hour:02}{min:02}{sec:02}Z");
    (date, datetime)
}

#[derive(Debug, Clone)]
pub struct AwsCredentials {
    pub access_key_id: String,
    pub secret_access_key: String,
    pub session_token: Option<String>,
    pub region: String,
}

impl AwsCredentials {
    pub fn from_setup_or_env(setup_vars: &BTreeMap<String, String>) -> Option<Self> {
        let get = |k: &str| {
            setup_vars
                .get(k)
                .filter(|s| !s.trim().is_empty())
                .cloned()
                .or_else(|| std::env::var(k).ok().filter(|s| !s.trim().is_empty()))
        };
        let access_key_id = get("AWS_ACCESS_KEY_ID")?;
        let secret_access_key = get("AWS_SECRET_ACCESS_KEY")?;
        let session_token = get("AWS_SESSION_TOKEN");
        let region = get("AWS_REGION").unwrap_or_else(|| "us-east-1".into());
        Some(Self {
            access_key_id,
            secret_access_key,
            session_token,
            region,
        })
    }
}

/// Sign an HTTP request with AWS Signature Version 4 (for Amazon Bedrock Runtime).
pub fn sign_aws_sigv4(
    method: &str,
    url_str: &str,
    body: &[u8],
    service: &str,
    creds: &AwsCredentials,
    epoch_secs: u64,
) -> Result<BTreeMap<String, String>, String> {
    let parsed = Url::parse(url_str).map_err(|e| format!("Invalid SigV4 URL: {e}"))?;
    let host = match parsed.port() {
        Some(p) => format!("{}:{p}", parsed.host_str().unwrap_or("")),
        None => parsed.host_str().unwrap_or("").to_string(),
    };
    let (date_stamp, amz_date) = format_amz_dates(epoch_secs);
    let payload_hash = sha256_hex(body);

    let canonical_uri = parsed
        .path()
        .split('/')
        .map(uri_encode_segment)
        .collect::<Vec<_>>()
        .join("/");
    let canonical_uri = if canonical_uri.is_empty() {
        "/".to_string()
    } else {
        canonical_uri
    };

    let mut query_pairs: Vec<(String, String)> = parsed
        .query_pairs()
        .map(|(k, v)| (uri_encode_segment(&k), uri_encode_segment(&v)))
        .collect();
    query_pairs.sort();
    let canonical_qs = query_pairs
        .into_iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");

    let mut signed_headers_map = BTreeMap::new();
    signed_headers_map.insert("host".to_string(), host.clone());
    signed_headers_map.insert("x-amz-content-sha256".to_string(), payload_hash.clone());
    signed_headers_map.insert("x-amz-date".to_string(), amz_date.clone());
    if let Some(tok) = creds.session_token.as_deref().filter(|s| !s.is_empty()) {
        signed_headers_map.insert("x-amz-security-token".to_string(), tok.to_string());
    }

    let canonical_headers = signed_headers_map
        .iter()
        .map(|(k, v)| format!("{k}:{}\n", v.trim()))
        .collect::<String>();
    let signed_headers_list = signed_headers_map
        .keys()
        .cloned()
        .collect::<Vec<_>>()
        .join(";");

    let canonical_req = format!(
        "{}\n{canonical_uri}\n{canonical_qs}\n{canonical_headers}\n{signed_headers_list}\n{payload_hash}",
        method.to_ascii_uppercase()
    );
    let scope = format!("{date_stamp}/{}/{service}/aws4_request", creds.region);
    let string_to_sign = format!(
        "AWS4-HMAC-SHA256\n{amz_date}\n{scope}\n{}",
        sha256_hex(canonical_req.as_bytes())
    );

    let k_date = hmac_sha256(format!("AWS4{}", creds.secret_access_key).as_bytes(), date_stamp.as_bytes());
    let k_region = hmac_sha256(&k_date, creds.region.as_bytes());
    let k_service = hmac_sha256(&k_region, service.as_bytes());
    let k_signing = hmac_sha256(&k_service, b"aws4_request");
    let sig = hex::encode(hmac_sha256(&k_signing, string_to_sign.as_bytes()));

    let auth = format!(
        "AWS4-HMAC-SHA256 Credential={}/{scope}, SignedHeaders={signed_headers_list}, Signature={sig}",
        creds.access_key_id
    );

    let mut out = BTreeMap::new();
    out.insert("Authorization".into(), auth);
    out.insert("x-amz-date".into(), amz_date);
    out.insert("x-amz-content-sha256".into(), payload_hash);
    if let Some(tok) = creds.session_token.as_deref().filter(|s| !s.is_empty()) {
        out.insert("x-amz-security-token".into(), tok.to_string());
    }
    Ok(out)
}

/// Detect Google Application Default Credentials file path (for Google Vertex AI status).
pub fn detect_google_adc_path() -> Option<String> {
    if let Ok(p) = std::env::var("GOOGLE_APPLICATION_CREDENTIALS") {
        if !p.trim().is_empty() && std::path::Path::new(&p).is_file() {
            return Some(p);
        }
    }
    #[cfg(windows)]
    if let Ok(appdata) = std::env::var("APPDATA") {
        let candidate = std::path::Path::new(&appdata)
            .join("gcloud")
            .join("application_default_credentials.json");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    #[cfg(not(windows))]
    if let Ok(home) = std::env::var("HOME") {
        let candidate = std::path::Path::new(&home)
            .join(".config/gcloud/application_default_credentials.json");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
    }
    None
}

/// Default OpenRouter / gateway attribution headers (never emits X-Stainless-*).
pub fn attribution_headers(provider_id: &str) -> BTreeMap<String, String> {
    let mut h = BTreeMap::new();
    if provider_id.eq_ignore_ascii_case("openrouter") {
        h.insert("HTTP-Referer".into(), "https://github.com/danielsolo707/SeaVoice".into());
        h.insert("X-Title".into(), "SeaVoice".into());
    }
    h
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signs_bedrock_request_with_deterministic_sigv4() {
        let creds = AwsCredentials {
            access_key_id: "AKIAIOSFODNN7EXAMPLE".into(),
            secret_access_key: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY".into(),
            session_token: None,
            region: "us-east-1".into(),
        };
        let hdrs = sign_aws_sigv4(
            "POST",
            "https://bedrock-runtime.us-east-1.amazonaws.com/model/anthropic.claude-sonnet-4-5/converse",
            br#"{"messages":[]}"#,
            "bedrock",
            &creds,
            1_700_000_000,
        )
        .unwrap();
        assert!(hdrs["Authorization"].starts_with("AWS4-HMAC-SHA256 Credential=AKIAIOSFODNN7EXAMPLE/20231114/us-east-1/bedrock/aws4_request"));
        assert_eq!(hdrs["x-amz-date"], "20231114T221320Z");
        assert_eq!(hdrs["x-amz-content-sha256"].len(), 64);
    }
}
