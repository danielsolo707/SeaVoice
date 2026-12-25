//! Preset-driven OAuth 2.0 manager (PKCE S256, OpenRouter PKCE key exchange, RFC 8628
//! Device Code flow, loopback callback server with landing page, Redirect URL Paste
//! fallback, stale-attempt cancellation, and per-credential refresh concurrency lock).
//! Mirrors opencode's `oauth/*`, `credential.ts`, and `features/connect/src/machine.rs`.

use crate::oauth_presets::{
    find_preset, oauth_presets_full_for, RedirectPreference, TokenEncoding, TokenResponseField,
};
use crate::schema::canonical_provider_alias;
use crate::vault::{OAuthTokenData, VaultV2};
use base64::Engine;
use engine_native_win::os_random_bytes;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use url::Url;

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// All fields optional except `provider_id` so the UI never needs to ask for URLs,
/// client IDs or scopes — presets supply verified defaults.
#[derive(Debug, Clone, Default, Deserialize)]
pub struct OAuthStartReq {
    pub provider_id: String,
    #[serde(default)]
    pub method_id: Option<String>,
    #[serde(default)]
    pub preset: Option<bool>,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub authorize_url: Option<String>,
    #[serde(default)]
    pub token_url: Option<String>,
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub scopes: Vec<String>,
    #[serde(default)]
    pub flow: Option<String>,
    #[serde(default)]
    pub device_url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthAttemptStatus {
    pub attempt_id: String,
    pub provider_id: String,
    pub state: String, // "pending" | "complete" | "failed" | "cancelled"
    pub authorize_url: String,
    #[serde(default)]
    pub user_code: Option<String>,
    #[serde(default)]
    pub redirect_uri: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub account_id: Option<String>,
}

#[derive(Debug, Clone)]
struct AttemptRecord {
    status: OAuthAttemptStatus,
    provider_id: String,
    token_url: String,
    client_id: String,
    verifier: String,
    csrf_state: String,
    redirect_uri: String,
    label: Option<String>,
    cancelled: bool,
    token_encoding: TokenEncoding,
    token_extra_fields: Vec<(String, String)>,
    token_headers: Vec<(String, String)>,
    response_field: TokenResponseField,
    account_base_url: Option<String>,
    account_extra_headers: Vec<(String, String)>,
    cancel_notify: Arc<tokio::sync::Notify>,
    created_at: Instant,
}

fn b64url(bytes: &[u8]) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// Fail-closed PKCE pair generation (never falls back to a fixed secret).
pub fn generate_pkce_pair() -> Result<(String, String), String> {
    let raw = os_random_bytes(32).map_err(|e| format!("OS randomness unavailable: {e}"))?;
    let verifier = b64url(&raw);
    let challenge = b64url(&Sha256::digest(verifier.as_bytes()));
    Ok((verifier, challenge))
}

fn random_b64url(len: usize) -> Result<String, String> {
    let bytes = os_random_bytes(len).map_err(|e| format!("OS randomness unavailable: {e}"))?;
    Ok(b64url(&bytes))
}

fn constant_time_eq(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in ab.iter().zip(bb.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Extract the usable credential from a token endpoint JSON body. Supports standard
/// `access_token` as well as OpenRouter `key` and Poe `api_key` responses.
pub fn extract_access_token(v: &Value) -> Option<String> {
    for field in ["access_token", "key", "api_key"] {
        if let Some(s) = v.get(field).and_then(Value::as_str) {
            if !s.trim().is_empty() {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn require_https_endpoint(url: &str, label: &str) -> Result<Url, String> {
    let parsed = Url::parse(url.trim()).map_err(|e| format!("Invalid {label}: {e}"))?;
    if parsed.scheme() != "https" {
        return Err(format!("{label} must use HTTPS"));
    }
    Ok(parsed)
}

fn is_loopback_host(host: Option<&str>) -> bool {
    matches!(host, Some("127.0.0.1" | "localhost" | "[::1]" | "::1"))
}

fn fail_attempt(attempts: &Mutex<HashMap<String, AttemptRecord>>, attempt_id: &str, msg: &str) {
    if let Some(rec) = attempts.lock().get_mut(attempt_id) {
        // Never overwrite a terminal state (especially a user-initiated cancel)
        // with a late background timeout or network error.
        if rec.status.state == "pending" {
            rec.status.state = "failed".into();
            rec.status.error = Some(msg.to_string());
        }
    }
}

/// Drop old attempts so verifier/state secrets do not accumulate forever in memory.
/// Pending attempts are kept longer than terminal ones because a loopback listener or
/// device-code poller may still be waiting on them.
fn prune_terminal_attempts(map: &mut HashMap<String, AttemptRecord>) {
    let now = Instant::now();
    map.retain(|_, rec| {
        let age = now.duration_since(rec.created_at);
        if rec.status.state == "pending" {
            age < Duration::from_secs(3_600)
        } else {
            age < Duration::from_secs(900)
        }
    });
}

const LANDING_HTML_OK: &str = r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>SeaVoice Connected</title>
<style>body{font-family:system-ui,sans-serif;background:#eef6f5;color:#172b2d;display:grid;place-items:center;min-height:100vh;margin:0}
.card{background:rgba(255,255,255,.82);border:1px solid rgba(25,95,90,.16);border-radius:18px;padding:28px 34px;text-align:center;box-shadow:0 12px 32px rgba(20,55,60,.08)}</style>
</head><body><div class="card"><h2>Connected to SeaVoice</h2><p>You can close this browser tab and return to SeaVoice.</p></div></body></html>"#;

fn landing_html_err(msg: &str) -> String {
    let safe = msg
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;");
    format!(
        r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>SeaVoice Sign-in Failed</title>
<style>body{{font-family:system-ui,sans-serif;background:#fff5f5;color:#4a1720;display:grid;place-items:center;min-height:100vh;margin:0}}
.card{{background:#fff;border:1px solid rgba(180,40,60,.2);border-radius:18px;padding:28px 34px;text-align:center;max-width:460px;box-shadow:0 12px 32px rgba(60,20,30,.08)}}</style>
</head><body><div class="card"><h2>Sign-in failed</h2><p>{safe}</p><p>You can close this tab and retry in SeaVoice.</p></div></body></html>"#
    )
}

async fn write_http_response(socket: &mut tokio::net::TcpStream, status: &str, body: &str) {
    let resp = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = socket.write_all(resp.as_bytes()).await;
    let _ = socket.shutdown().await;
}

pub const CHATGPT_CODEX_BASE_URL: &str = "https://chatgpt.com/backend-api/codex";

#[derive(Debug, Clone)]
pub struct CopilotSessionToken {
    pub token: String,
    pub api_base_url: Option<String>,
    pub expires_at_ms: u64,
}

pub fn is_chatgpt_codex_base_url(base_url: &str) -> bool {
    base_url
        .to_ascii_lowercase()
        .contains("chatgpt.com/backend-api/codex")
}

pub fn is_openai_platform_default(base_url: Option<&str>) -> bool {
    match base_url.map(str::trim).filter(|s| !s.is_empty()) {
        None => true,
        Some(u) => Url::parse(u)
            .ok()
            .and_then(|p| p.host_str().map(|h| h.eq_ignore_ascii_case("api.openai.com")))
            .unwrap_or(false),
    }
}

pub fn is_raw_github_oauth_token(token: &str) -> bool {
    let t = token.trim();
    t.starts_with("ghu_") || t.starts_with("gho_") || t.starts_with("github_pat_") || t.starts_with("ghp_")
}

/// Extract the `chatgpt_account_id` routing header value from an OpenAI ChatGPT OAuth JWT
/// (`id_token` or `access_token`) without logging or validating signatures.
pub fn extract_chatgpt_account_id_from_jwt(token: &str) -> Option<String> {
    let payload_b64 = token.trim().split('.').nth(1)?;
    let decoded = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(payload_b64)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE.decode(payload_b64))
        .ok()?;
    let claims: Value = serde_json::from_slice(&decoded).ok()?;
    let candidates = [
        claims["https://api.openai.com/auth"]["chatgpt_account_id"].as_str(),
        claims["chatgpt_account_id"].as_str(),
        claims["https://api.openai.com/auth"]["organizations"][0]["id"].as_str(),
        claims["organizations"][0]["id"].as_str(),
    ];
    candidates
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
        .map(String::from)
}

pub struct OAuthManager {
    attempts: Arc<Mutex<HashMap<String, AttemptRecord>>>,
    refresh_locks: Arc<tokio::sync::Mutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>>,
    copilot_cache: Arc<Mutex<HashMap<String, CopilotSessionToken>>>,
}

impl Default for OAuthManager {
    fn default() -> Self {
        Self::new()
    }
}

impl OAuthManager {
    pub fn new() -> Self {
        Self {
            attempts: Arc::new(Mutex::new(HashMap::new())),
            refresh_locks: Arc::new(tokio::sync::Mutex::new(HashMap::new())),
            copilot_cache: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    /// Exchange a raw GitHub OAuth token (`ghu_` / `gho_`) for a short-lived Copilot
    /// inference session token via `GET https://api.github.com/copilot_internal/v2/token`.
    /// Cached in memory by SHA-256 hash of the raw token until 5 minutes before expiry.
    pub async fn resolve_copilot_session_token(
        &self,
        http: &reqwest::Client,
        github_token: &str,
    ) -> Result<CopilotSessionToken, String> {
        let cache_key = hex::encode(Sha256::digest(github_token.trim().as_bytes()));
        let now = unix_ms();
        let margin_ms = 5 * 60 * 1_000;
        if let Some(hit) = self.copilot_cache.lock().get(&cache_key).cloned() {
            if hit.expires_at_ms > now.saturating_add(margin_ms) {
                return Ok(hit);
            }
        }
        let resp = http
            .get("https://api.github.com/copilot_internal/v2/token")
            .header("Authorization", format!("token {}", github_token.trim()))
            .header("Accept", "application/json")
            .header("User-Agent", concat!("SeaVoice/", env!("CARGO_PKG_VERSION")))
            .header("Editor-Version", "opencode/1.0")
            .header("X-GitHub-Api-Version", "2026-08-01")
            .timeout(Duration::from_secs(15))
            .send()
            .await
            .map_err(|e| format!("Copilot token exchange failed: {}", crate::secret::redact_text(&e.to_string())))?;
        let status = resp.status();
        let body_text = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(format!(
                "GitHub Copilot token exchange HTTP {status}: {} (verify your GitHub account has an active Copilot plan).",
                crate::secret::redact_and_truncate(&body_text, 220)
            ));
        }
        let v: Value = serde_json::from_str(&body_text)
            .map_err(|e| format!("GitHub Copilot token exchange returned invalid JSON: {e}"))?;
        let token = v["token"]
            .as_str()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| "GitHub Copilot token exchange returned empty 'token'".to_string())?
            .to_string();
        let expires_at_ms = v["expires_at"]
            .as_u64()
            .filter(|&s| s > 0)
            .map(|s| s.saturating_mul(1_000))
            .unwrap_or_else(|| now.saturating_add(25 * 60 * 1_000));
        let api_base_url = v["endpoints"]["api"]
            .as_str()
            .map(str::trim)
            .filter(|s| s.starts_with("https://"))
            .map(|s| s.trim_end_matches('/').to_string());
        let entry = CopilotSessionToken {
            token,
            api_base_url,
            expires_at_ms,
        };
        self.copilot_cache.lock().insert(cache_key, entry.clone());
        Ok(entry)
    }

    /// Backwards-compatible entry point; resolves presets via `start`.
    pub async fn start_pkce(
        &self,
        vault: Arc<VaultV2>,
        http: reqwest::Client,
        req: OAuthStartReq,
    ) -> Result<OAuthAttemptStatus, String> {
        self.start(vault, http, req).await
    }

    /// Unified entry point: resolves a built-in preset (or explicit overrides) and
    /// dispatches to the PKCE or Device Code flow.
    pub async fn start(
        &self,
        vault: Arc<VaultV2>,
        http: reqwest::Client,
        req: OAuthStartReq,
    ) -> Result<OAuthAttemptStatus, String> {
        let provider_id = canonical_provider_alias(req.provider_id.trim());
        if provider_id.is_empty() {
            return Err("provider_id is required".into());
        }
        let preset: Option<crate::oauth_presets::OAuthPreset> =
            if let Some(mid) = req.method_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                Some(
                    find_preset(&provider_id, mid).ok_or_else(|| {
                        format!("Unknown OAuth method '{mid}' for provider '{provider_id}'")
                    })?,
                )
            } else if req.preset != Some(false) {
                oauth_presets_full_for(&provider_id).into_iter().next()
            } else {
                None
            };

        let flow = req
            .flow
            .clone()
            .or_else(|| preset.as_ref().map(|p| p.info.flow.clone()))
            .unwrap_or_else(|| "pkce".into())
            .trim()
            .to_ascii_lowercase();

        let explicit_urls = req.authorize_url.is_some() || req.token_url.is_some() || req.client_id.is_some();
        if preset.is_none() && !explicit_urls {
            return Err("This provider has no built-in OAuth sign-in; please use an API key".into());
        }

        // OpenAI's deviceauth endpoints are custom (not RFC 8628). The browser PKCE
        // method is the verified, prominent sign-in path for ChatGPT/Codex.
        if preset.as_ref().is_some_and(|p| p.info.method_id == "chatgpt-device")
            && req.device_url.is_none()
            && req.token_url.is_none()
        {
            return Err(
                "ChatGPT device-code sign-in uses OpenAI's custom deviceauth exchange; please use the 'Sign in with ChatGPT (Codex browser)' method instead."
                    .into(),
            );
        }

        let token_url = req
            .token_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| preset.as_ref().and_then(|p| p.info.token_url.clone()))
            .ok_or_else(|| "OAuth token_url is required".to_string())?;
        require_https_endpoint(&token_url, "token_url")?;

        let client_id = req
            .client_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| preset.as_ref().and_then(|p| p.client_id.clone()))
            .unwrap_or_default();

        let scopes = if !req.scopes.is_empty() {
            req.scopes.clone()
        } else {
            preset.as_ref().map(|p| p.scopes.clone()).unwrap_or_default()
        };

        let token_encoding = preset
            .as_ref()
            .map(|p| p.token_encoding)
            .unwrap_or(TokenEncoding::Form);
        let token_extra_fields = preset
            .as_ref()
            .map(|p| p.token_extra_fields.clone())
            .unwrap_or_default();
        let token_headers = preset
            .as_ref()
            .map(|p| p.token_headers.clone())
            .unwrap_or_default();
        let response_field = preset
            .as_ref()
            .map(|p| p.response_field)
            .unwrap_or(TokenResponseField::AccessToken);
        let account_base_url = preset.as_ref().and_then(|p| p.account_base_url.clone());
        let account_extra_headers = preset
            .as_ref()
            .map(|p| p.account_extra_headers.clone())
            .unwrap_or_default();

        if flow == "device" {
            let device_url = req
                .device_url
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from)
                .or_else(|| preset.as_ref().and_then(|p| p.info.device_url.clone()))
                .ok_or_else(|| "OAuth device_url is required for device flow".to_string())?;
            return start_device_inner(
                    self.attempts.clone(),
                    vault,
                    http,
                    &provider_id,
                    req.label.as_deref(),
                    &device_url,
                    &token_url,
                    &client_id,
                    &scopes,
                    preset.as_ref(),
                    token_extra_fields,
                    token_headers,
                    response_field,
                    account_base_url,
                    account_extra_headers,
                )
                .await;
        }

        if flow != "pkce" && flow != "pkce-key-exchange" {
            return Err(format!("Unsupported OAuth flow '{flow}'"));
        }
        let authorize_url = req
            .authorize_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from)
            .or_else(|| preset.as_ref().and_then(|p| p.info.authorize_url.clone()))
            .ok_or_else(|| "OAuth authorize_url is required for PKCE flow".to_string())?;
        let parsed_auth = Url::parse(&authorize_url)
            .map_err(|e| format!("Invalid authorize_url: {e}"))?;
        if !(parsed_auth.scheme() == "https"
            || (parsed_auth.scheme() == "http" && is_loopback_host(parsed_auth.host_str())))
        {
            return Err("authorize_url must use HTTPS (or a loopback URL)".into());
        }
        let minimal = preset.as_ref().map(|p| p.authorize_minimal).unwrap_or(false);
        if !minimal && client_id.is_empty() {
            return Err("OAuth client_id is required".into());
        }

        let redirect_pref = preset
            .as_ref()
            .map(|p| p.redirect.clone())
            .unwrap_or(RedirectPreference::Ephemeral);
        let (listener, redirect_uri) = bind_redirect_listener(&redirect_pref).await?;
        let (verifier, challenge) = generate_pkce_pair()?;
        let csrf_state = random_b64url(16)?;
        let attempt_id = format!(
            "oauth_{}",
            hex::encode(
                os_random_bytes(6).map_err(|e| format!("OS randomness unavailable: {e}"))?
            )
        );

        let authorize_url = build_pkce_authorize_url(
            &authorize_url,
            Some(&client_id),
            &scopes,
            &redirect_uri,
            &csrf_state,
            &challenge,
            &preset
                .as_ref()
                .map(|p| p.extra_authorize_params.clone())
                .unwrap_or_default(),
            preset.as_ref().map(|p| p.authorize_callback_param).unwrap_or(false),
            minimal,
        )?
        .to_string();

        let status = OAuthAttemptStatus {
            attempt_id: attempt_id.clone(),
            provider_id: provider_id.clone(),
            state: "pending".into(),
            authorize_url,
            user_code: None,
            redirect_uri: Some(redirect_uri.clone()),
            error: None,
            account_id: None,
        };
        let cancel_notify = Arc::new(tokio::sync::Notify::new());
        {
            let mut map = self.attempts.lock();
            prune_terminal_attempts(&mut map);
            map.insert(
                attempt_id.clone(),
                AttemptRecord {
                    status: status.clone(),
                    provider_id: provider_id.clone(),
                    token_url,
                    client_id,
                    verifier,
                    csrf_state,
                    redirect_uri,
                    label: req.label.clone(),
                    cancelled: false,
                    token_encoding,
                    token_extra_fields,
                    token_headers,
                    response_field,
                    account_base_url,
                    account_extra_headers,
                    cancel_notify: cancel_notify.clone(),
                    created_at: Instant::now(),
                },
            );
        }

        let attempts = self.attempts.clone();
        let aid = attempt_id.clone();
        tokio::spawn(async move {
            loopback_callback_task(attempts, vault, http, aid, listener, cancel_notify).await;
        });

        Ok(status)
    }

    pub fn status(&self, attempt_id: &str) -> Option<OAuthAttemptStatus> {
        self.attempts.lock().get(attempt_id).map(|r| r.status.clone())
    }

    pub fn cancel(&self, attempt_id: &str) -> bool {
        let mut map = self.attempts.lock();
        if let Some(rec) = map.get_mut(attempt_id) {
            rec.cancelled = true;
            if rec.status.state == "pending" {
                rec.status.state = "cancelled".into();
            }
            rec.cancel_notify.notify_one();
            return true;
        }
        false
    }

    /// Manual Redirect URL Paste fallback (mirrors OpenCode's `PasteRedirect` step!).
    pub async fn submit_redirect_paste(
        &self,
        vault: &VaultV2,
        http: &reqwest::Client,
        attempt_id: &str,
        pasted: &str,
    ) -> Result<OAuthAttemptStatus, String> {
        complete_from_redirect_inner(&self.attempts, vault, http, attempt_id, pasted.trim()).await
    }

    /// Concurrency-locked OAuth token refresh: 16 concurrent requests share ONE refresh call,
    /// and a structured OAuth `invalid_grant` marks the credential `rejected: true`.
    pub async fn refresh_if_needed(
        &self,
        vault: &VaultV2,
        http: &reqwest::Client,
        account_id: &str,
        token_url: &str,
        client_id: &str,
    ) -> Result<OAuthTokenData, String> {
        let lock = {
            let mut map = self.refresh_locks.lock().await;
            map.entry(account_id.to_string())
                .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
                .clone()
        };
        let _guard = lock.lock().await;
        let cred = vault
            .get_account_credential(account_id)
            .ok_or_else(|| "OAuth account missing".to_string())?;
        let cur = cred
            .oauth
            .ok_or_else(|| "Account has no OAuth token".to_string())?;
        if cur.rejected {
            return Err("OAuth session was revoked; please sign in again.".into());
        }
        let now = unix_ms();
        let margin_ms = 5 * 60 * 1_000;
        if cur.expires_at_ms == 0 || cur.expires_at_ms > now + margin_ms {
            return Ok(cur);
        }
        if cur.refresh.is_empty() {
            return Err("OAuth token expired and no refresh token is available.".into());
        }
        require_https_endpoint(token_url, "token_url")?;

        let resp = http
            .post(token_url)
            .form(&[
                ("grant_type", "refresh_token"),
                ("refresh_token", cur.refresh.as_str()),
                ("client_id", client_id),
            ])
            .timeout(Duration::from_secs(20))
            .send()
            .await
            .map_err(|e| crate::secret::redact_text(&e.to_string()))?;
        let status = resp.status();
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            if is_invalid_grant(&body) {
                let invalidated = OAuthTokenData {
                    access: String::new(),
                    refresh: String::new(),
                    expires_at_ms: 0,
                    rejected: true,
                    account_label: cur.account_label.clone(),
                };
                let _ = vault.save_oauth_account(
                    &cred.provider_id,
                    Some(account_id),
                    Some(&cred.label),
                    &invalidated,
                );
                return Err("OAuth refresh rejected (invalid_grant); sign in again required.".into());
            }
            return Err(format!(
                "OAuth refresh HTTP {status}: {}",
                crate::secret::redact_and_truncate(&body, 256)
            ));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let access = extract_access_token(&v)
            .ok_or_else(|| "OAuth refresh returned empty access_token".to_string())?;
        let refresh = v["refresh_token"]
            .as_str()
            .map(String::from)
            .unwrap_or(cur.refresh);
        let expires_in = v["expires_in"].as_u64().unwrap_or(3600);
        let updated = OAuthTokenData {
            access,
            refresh,
            expires_at_ms: unix_ms().saturating_add(expires_in.saturating_mul(1_000)),
            rejected: false,
            account_label: cur.account_label,
        };
        vault.save_oauth_account(&cred.provider_id, Some(account_id), Some(&cred.label), &updated)?;
        Ok(updated)
    }
}

fn is_invalid_grant(body: &str) -> bool {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("error").and_then(Value::as_str).map(String::from))
        .is_some_and(|e| e == "invalid_grant")
}

async fn bind_redirect_listener(pref: &RedirectPreference) -> Result<(TcpListener, String), String> {
    match pref {
        RedirectPreference::Ephemeral => {
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|e| format!("Cannot start loopback callback server: {e}"))?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            Ok((listener, format!("http://127.0.0.1:{port}/callback")))
        }
        RedirectPreference::Fixed { host, ports, path } => {
            for &port in ports {
                for _ in 0..10 {
                    match TcpListener::bind((*host, port)).await {
                        Ok(listener) => {
                            return Ok((listener, format!("http://{host}:{port}{path}")));
                        }
                        Err(_) => tokio::time::sleep(Duration::from_millis(200)).await,
                    }
                }
            }
            // Fallback to ephemeral only if all preferred ports are busy.
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .map_err(|e| format!("Cannot start loopback callback server: {e}"))?;
            let port = listener.local_addr().map_err(|e| e.to_string())?.port();
            Ok((listener, format!("http://127.0.0.1:{port}{path}")))
        }
    }
}

fn build_pkce_authorize_url(
    authorize_url: &str,
    client_id: Option<&str>,
    scopes: &[String],
    redirect_uri: &str,
    csrf_state: &str,
    challenge: &str,
    extra_params: &[(String, String)],
    callback_param: bool,
    minimal: bool,
) -> Result<Url, String> {
    let mut url = Url::parse(authorize_url.trim())
        .map_err(|e| format!("Invalid authorize_url: {e}"))?;
    {
        let mut q = url.query_pairs_mut();
        if callback_param {
            q.append_pair("callback_url", redirect_uri);
        } else {
            if !minimal {
                q.append_pair("response_type", "code");
                if let Some(cid) = client_id.filter(|s| !s.trim().is_empty()) {
                    q.append_pair("client_id", cid.trim());
                }
                q.append_pair("redirect_uri", redirect_uri);
            }
        }
        q.append_pair("code_challenge", challenge);
        q.append_pair("code_challenge_method", "S256");
        q.append_pair("state", csrf_state);
        if !scopes.is_empty() {
            q.append_pair("scope", &scopes.join(" "));
        }
        const RESERVED: &[&str] = &[
            "callback_url",
            "redirect_uri",
            "client_id",
            "response_type",
            "code_challenge",
            "code_challenge_method",
            "state",
            "scope",
        ];
        for (k, v) in extra_params {
            if !RESERVED.contains(&k.as_str()) {
                q.append_pair(k, v);
            }
        }
    }
    Ok(url)
}

async fn loopback_callback_task(
    attempts: Arc<Mutex<HashMap<String, AttemptRecord>>>,
    vault: Arc<VaultV2>,
    http: reqwest::Client,
    aid: String,
    listener: TcpListener,
    cancel_notify: Arc<tokio::sync::Notify>,
) {
    // OpenRouter's authorize page allows up to 10 minutes for the user to finish
    // signing in, so match that window instead of expiring after 5 minutes.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(600);
    loop {
        let expected_path = {
            let map = attempts.lock();
            match map.get(&aid) {
                Some(rec) if !rec.cancelled && rec.status.state == "pending" => Url::parse(
                    &rec.redirect_uri,
                )
                .map(|u| u.path().to_string())
                .unwrap_or_else(|_| "/callback".into()),
                _ => return,
            }
        };
        let now = tokio::time::Instant::now();
        if now >= deadline {
            fail_attempt(&attempts, &aid, "OAuth sign-in timed out before browser callback");
            return;
        }
        let accepted = tokio::select! {
            biased;
            _ = cancel_notify.notified() => return,
            res = tokio::time::timeout(deadline - now, listener.accept()) => res,
        };
        let Ok(Ok((mut socket, _))) = accepted else {
            fail_attempt(&attempts, &aid, "OAuth sign-in timed out before browser callback");
            return;
        };
        let mut buf = [0u8; 8192];
        let n = match tokio::time::timeout(Duration::from_secs(5), socket.read(&mut buf)).await {
            Ok(Ok(n)) => n,
            _ => continue,
        };
        let request_text = String::from_utf8_lossy(&buf[..n]);
        let path = request_text
            .lines()
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .unwrap_or("/");
        // Ignore unrelated requests (favicon.ico, browser probes, preflights) and KEEP WAITING.
        let Ok(url) = Url::parse(&format!("http://127.0.0.1{path}")) else {
            write_http_response(&mut socket, "404 Not Found", "Not Found").await;
            continue;
        };
        if url.path() != expected_path {
            write_http_response(&mut socket, "404 Not Found", "Not Found").await;
            continue;
        }
        let has_code = url.query_pairs().any(|(k, _)| k == "code");
        let has_error = url.query_pairs().any(|(k, _)| k == "error");
        if !has_code && !has_error {
            write_http_response(&mut socket, "404 Not Found", "Not Found").await;
            continue;
        }

        let result = complete_from_redirect_inner(&attempts, &vault, &http, &aid, url.as_str()).await;
        match result {
            Ok(_) => write_http_response(&mut socket, "200 OK", LANDING_HTML_OK).await,
            Err(err) => {
                fail_attempt(&attempts, &aid, &err);
                write_http_response(&mut socket, "400 Bad Request", &landing_html_err(&err)).await;
            }
        }
        return;
    }
}

async fn exchange_code_for_token(
    http: &reqwest::Client,
    rec: &AttemptRecord,
    code: &str,
) -> Result<Value, String> {
    let mut req = match rec.token_encoding {
        TokenEncoding::Json => {
            let mut body = serde_json::Map::new();
            body.insert("code".into(), Value::String(code.to_string()));
            body.insert("code_verifier".into(), Value::String(rec.verifier.clone()));
            for (k, v) in &rec.token_extra_fields {
                body.insert(k.clone(), Value::String(v.clone()));
            }
            http.post(&rec.token_url).json(&Value::Object(body))
        }
        TokenEncoding::Form => {
            let mut form: Vec<(String, String)> = vec![
                ("grant_type".into(), "authorization_code".into()),
                ("code".into(), code.to_string()),
                ("redirect_uri".into(), rec.redirect_uri.clone()),
                ("code_verifier".into(), rec.verifier.clone()),
            ];
            if !rec.client_id.is_empty() {
                form.push(("client_id".into(), rec.client_id.clone()));
            }
            form.extend(rec.token_extra_fields.clone());
            http.post(&rec.token_url).form(&form)
        }
    };
    for (k, v) in &rec.token_headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| crate::secret::redact_text(&e.to_string()))?;
    let status = resp.status();
    if !status.is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(format!(
            "OAuth token exchange HTTP {status}: {}",
            crate::secret::redact_and_truncate(&body, 256)
        ));
    }
    resp.json::<Value>()
        .await
        .map_err(|e| format!("OAuth token response was not JSON: {e}"))
}

fn token_data_from_response(
    v: &Value,
    field: TokenResponseField,
    label: Option<&str>,
) -> Result<OAuthTokenData, String> {
    let preferred = match field {
        TokenResponseField::AccessToken => "access_token",
        TokenResponseField::Key => "key",
        TokenResponseField::ApiKey => "api_key",
    };
    let access = v
        .get(preferred)
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(String::from)
        .or_else(|| extract_access_token(v))
        .ok_or_else(|| format!("Token endpoint returned empty '{preferred}'"))?;
    let expires_at_ms = match v["expires_in"].as_u64() {
        Some(secs) if secs > 0 => unix_ms().saturating_add(secs.saturating_mul(1_000)),
        _ => 0,
    };
    Ok(OAuthTokenData {
        access,
        refresh: v["refresh_token"].as_str().unwrap_or("").to_string(),
        expires_at_ms,
        rejected: false,
        account_label: label.map(String::from),
    })
}

async fn complete_from_redirect_inner(
    attempts: &Mutex<HashMap<String, AttemptRecord>>,
    vault: &VaultV2,
    http: &reqwest::Client,
    attempt_id: &str,
    redirect_or_code: &str,
) -> Result<OAuthAttemptStatus, String> {
    let rec = {
        let map = attempts.lock();
        let rec = map
            .get(attempt_id)
            .ok_or_else(|| "Unknown OAuth attempt".to_string())?
            .clone();
        if rec.cancelled || rec.status.state == "cancelled" {
            return Err("OAuth sign-in was cancelled".into());
        }
        match rec.status.state.as_str() {
            "pending" => {}
            "complete" => return Ok(rec.status.clone()),
            _ => {
                return Err(rec
                    .status
                    .error
                    .clone()
                    .unwrap_or_else(|| "OAuth sign-in failed".into()))
            }
        }
        rec
    };

    let Ok(url) = Url::parse(redirect_or_code.trim()) else {
        let msg = "Pasted redirect must be a full callback URL including ?code=...&state=...".to_string();
        fail_attempt(attempts, attempt_id, &msg);
        return Err(msg);
    };
    let mut code = None;
    let mut got_state = None;
    let mut remote_error = None;
    let mut remote_error_description = None;
    for (k, v) in url.query_pairs() {
        match k.as_ref() {
            "code" => code = Some(v.into_owned()),
            "state" => got_state = Some(v.into_owned()),
            "error" => remote_error = Some(v.into_owned()),
            "error_description" => remote_error_description = Some(v.into_owned()),
            _ => {}
        }
    }
    if let Some(err) = remote_error {
        let msg = match remote_error_description.filter(|s| !s.trim().is_empty()) {
            Some(desc) => format!("OAuth provider returned error: {err}: {desc}"),
            None => format!("OAuth provider returned error: {err}"),
        };
        fail_attempt(attempts, attempt_id, &msg);
        return Err(msg);
    }
    // CSRF state is mandatory for every PKCE flow (both loopback and pasted URLs).
    let Some(state) = got_state else {
        let msg = "Redirect URL missing 'state' (CSRF protection)".to_string();
        fail_attempt(attempts, attempt_id, &msg);
        return Err(msg);
    };
    if !constant_time_eq(&state, &rec.csrf_state) {
        let msg = "OAuth state mismatch (CSRF protection triggered)".to_string();
        fail_attempt(attempts, attempt_id, &msg);
        return Err(msg);
    }
    let Some(code) = code.filter(|s| !s.trim().is_empty()) else {
        let msg = "Redirect URL missing 'code' query parameter".to_string();
        fail_attempt(attempts, attempt_id, &msg);
        return Err(msg);
    };

    let v = match exchange_code_for_token(http, &rec, &code).await {
        Ok(v) => v,
        Err(msg) => {
            fail_attempt(attempts, attempt_id, &msg);
            return Err(msg);
        }
    };
    // The user may have cancelled (or the attempt timed out) while the token
    // exchange was in flight. Re-check before persisting anything.
    let still_active = {
        let map = attempts.lock();
        map.get(attempt_id)
            .is_some_and(|r| !r.cancelled && r.status.state == "pending")
    };
    if !still_active {
        return Err("OAuth sign-in was cancelled before completion".into());
    }
    let token = match token_data_from_response(&v, rec.response_field, rec.label.as_deref()) {
        Ok(t) => t,
        Err(msg) => {
            fail_attempt(attempts, attempt_id, &msg);
            return Err(msg);
        }
    };
    let mut headers: HashMap<String, String> = rec.account_extra_headers.into_iter().collect();
    if matches!(
        rec.provider_id.as_str(),
        "openai" | "openai-codex" | "openai-chatgpt"
    ) && !headers.keys().any(|k| k.eq_ignore_ascii_case("chatgpt-account-id"))
    {
        let account_id = v["id_token"]
            .as_str()
            .and_then(extract_chatgpt_account_id_from_jwt)
            .or_else(|| extract_chatgpt_account_id_from_jwt(&token.access));
        if let Some(acct_id) = account_id {
            headers.insert("chatgpt-account-id".into(), acct_id);
        }
    }
    let acc = match vault.save_oauth_account_with_meta(
        &rec.provider_id,
        rec.label.as_deref(),
        &token,
        rec.account_base_url.as_deref(),
        (!headers.is_empty()).then_some(&headers),
    ) {
        Ok(acc) => acc,
        Err(msg) => {
            fail_attempt(attempts, attempt_id, &msg);
            return Err(msg);
        }
    };
    let outcome = {
        let mut map = attempts.lock();
        match map.get_mut(attempt_id) {
            Some(r) if !r.cancelled && r.status.state == "pending" => {
                r.status.state = "complete".into();
                r.status.account_id = Some(acc.id.clone());
                Ok(r.status.clone())
            }
            _ => Err(()),
        }
    };
    match outcome {
        Ok(status) => Ok(status),
        Err(()) => {
            // Cancelled (or pruned) during the vault write: roll back the account.
            let _ = vault.remove_account(&acc.id);
            Err("OAuth sign-in was cancelled before completion".into())
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_device_inner(
    attempts: Arc<Mutex<HashMap<String, AttemptRecord>>>,
    vault: Arc<VaultV2>,
    http: reqwest::Client,
    provider_id: &str,
    label: Option<&str>,
    device_url: &str,
    token_url: &str,
    client_id: &str,
    scopes: &[String],
    preset: Option<&crate::oauth_presets::OAuthPreset>,
    token_extra_fields: Vec<(String, String)>,
    token_headers: Vec<(String, String)>,
    response_field: TokenResponseField,
    account_base_url: Option<String>,
    account_extra_headers: Vec<(String, String)>,
) -> Result<OAuthAttemptStatus, String> {
    require_https_endpoint(device_url, "device_url")?;
    if client_id.is_empty() {
        return Err("OAuth client_id is required for device flow".into());
    }
    let mut device_form: Vec<(String, String)> = vec![("client_id".into(), client_id.to_string())];
    if !scopes.is_empty() {
        device_form.push(("scope".into(), scopes.join(" ")));
    }
    let device_extra = preset
        .map(|p| p.device_extra_fields.clone())
        .unwrap_or_default();
    device_form.extend(device_extra);
    let device_headers = preset.map(|p| p.device_headers.clone()).unwrap_or_default();
    let poll_padding_ms = preset.map(|p| p.device_poll_padding_ms).unwrap_or(3000);
    let default_interval_secs = preset.map(|p| p.device_default_interval_secs).unwrap_or(5);

    let mut dev_req = http.post(device_url).form(&device_form);
    for (k, v) in &device_headers {
        dev_req = dev_req.header(k.as_str(), v.as_str());
    }
    let resp = dev_req
        .timeout(Duration::from_secs(20))
        .send()
        .await
        .map_err(|e| crate::secret::redact_text(&e.to_string()))?;
    let status = resp.status();
    let v: Value = resp
        .json()
        .await
        .map_err(|e| format!("Device authorization endpoint returned invalid JSON (HTTP {status}): {e}"))?;
    if !status.is_success() {
        return Err(format!(
            "Device authorization HTTP {status}: {}",
            crate::secret::redact_and_truncate(&v.to_string(), 256)
        ));
    }
    let device_code = v["device_code"]
        .as_str()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "Device authorization response missing device_code".to_string())?
        .to_string();
    let user_code = v["user_code"].as_str().unwrap_or("").to_string();
    let verification_uri = v["verification_uri"]
        .as_str()
        .or_else(|| v["verification_url"].as_str())
        .or_else(|| v["verification_uri_complete"].as_str())
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| "https://auth.openai.com/codex/device".into());
    let interval_secs = v["interval"].as_u64().unwrap_or(default_interval_secs).max(1);
    let expires_in_secs = v["expires_in"].as_u64().unwrap_or(900).clamp(60, 1800);
    let poll_delay_ms = interval_secs
        .saturating_mul(1_000)
        .saturating_add(poll_padding_ms);

    let attempt_id = format!(
        "oauth_{}",
        hex::encode(
            os_random_bytes(6).map_err(|e| format!("OS randomness unavailable: {e}"))?
        )
    );
    let status_obj = OAuthAttemptStatus {
        attempt_id: attempt_id.clone(),
        provider_id: provider_id.to_string(),
        state: "pending".into(),
        authorize_url: verification_uri,
        user_code: (!user_code.is_empty()).then_some(user_code),
        redirect_uri: None,
        error: None,
        account_id: None,
    };
    {
        let mut map = attempts.lock();
        prune_terminal_attempts(&mut map);
        map.insert(
            attempt_id.clone(),
            AttemptRecord {
                status: status_obj.clone(),
                provider_id: provider_id.to_string(),
                token_url: token_url.to_string(),
                client_id: client_id.to_string(),
                verifier: String::new(),
                csrf_state: String::new(),
                redirect_uri: String::new(),
                label: label.map(String::from),
                cancelled: false,
                token_encoding: TokenEncoding::Form,
                token_extra_fields,
                token_headers,
                response_field,
                account_base_url,
                account_extra_headers,
                cancel_notify: Arc::new(tokio::sync::Notify::new()),
                created_at: Instant::now(),
            },
        );
    }

    let aid = attempt_id.clone();
    tokio::spawn(async move {
        device_poll_task(
            attempts,
            vault,
            http,
            aid,
            device_code,
            poll_delay_ms,
            poll_padding_ms,
            expires_in_secs,
            device_headers,
        )
        .await;
    });

    Ok(status_obj)
}

#[derive(Debug, PartialEq, Eq)]
enum DevicePollOutcome {
    Token,
    Pending,
    SlowDown { next_delay_ms: u64 },
    Fail(String),
}

/// Classify a device-token polling response.
/// GitHub returns HTTP 200 OK with `{"error":"authorization_pending"}` (and
/// `slow_down` / `access_denied` / `expired_token`), whereas RFC 8628 uses HTTP 400.
/// Always inspect a non-empty JSON `error` field before treating HTTP 2xx as a token.
fn classify_device_poll_response(
    status: reqwest::StatusCode,
    v: &Value,
    delay_ms: u64,
    poll_padding_ms: u64,
) -> DevicePollOutcome {
    if let Some(err) = v
        .get("error")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return match err {
            "authorization_pending" => DevicePollOutcome::Pending,
            "slow_down" => {
                let next_delay_ms = match v.get("interval").and_then(Value::as_u64).filter(|&s| s > 0) {
                    Some(secs) => secs
                        .saturating_mul(1_000)
                        .saturating_add(poll_padding_ms)
                        .max(delay_ms.saturating_add(5_000)),
                    None => delay_ms.saturating_add(5_000),
                };
                DevicePollOutcome::SlowDown { next_delay_ms }
            }
            "access_denied" | "expired_token" => {
                DevicePollOutcome::Fail(format!("Device sign-in {err}"))
            }
            _ => {
                let desc = v["error_description"].as_str().unwrap_or("");
                let fallback = v.to_string();
                let detail = if desc.is_empty() { &fallback } else { desc };
                DevicePollOutcome::Fail(format!(
                    "Device token exchange HTTP {status}: {}",
                    crate::secret::redact_and_truncate(detail, 256)
                ))
            }
        };
    }
    if status.is_success() {
        return DevicePollOutcome::Token;
    }
    let desc = v["error_description"].as_str().unwrap_or("");
    let fallback = v.to_string();
    let detail = if desc.is_empty() { &fallback } else { desc };
    DevicePollOutcome::Fail(format!(
        "Device token exchange HTTP {status}: {}",
        crate::secret::redact_and_truncate(detail, 256)
    ))
}

#[allow(clippy::too_many_arguments)]
async fn device_poll_task(
    attempts: Arc<Mutex<HashMap<String, AttemptRecord>>>,
    vault: Arc<VaultV2>,
    http: reqwest::Client,
    aid: String,
    device_code: String,
    initial_delay_ms: u64,
    poll_padding_ms: u64,
    expires_in_secs: u64,
    device_headers: Vec<(String, String)>,
) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(expires_in_secs);
    let mut delay_ms = initial_delay_ms;
    loop {
        let rec = {
            let map = attempts.lock();
            match map.get(&aid) {
                Some(r) if !r.cancelled && r.status.state == "pending" => r.clone(),
                _ => return,
            }
        };
        let now = tokio::time::Instant::now();
        if now >= deadline {
            fail_attempt(&attempts, &aid, "Device sign-in timed out; please try again");
            return;
        }
        tokio::select! {
            biased;
            _ = rec.cancel_notify.notified() => return,
            _ = tokio::time::sleep(Duration::from_millis(delay_ms).min(deadline - now)) => {}
        }
        // Cancellation may have arrived while sleeping or be visible only via the map.
        let active = attempts
            .lock()
            .get(&aid)
            .is_some_and(|r| !r.cancelled && r.status.state == "pending");
        if !active {
            return;
        }

        let mut form: Vec<(String, String)> = vec![
            ("client_id".into(), rec.client_id.clone()),
            ("device_code".into(), device_code.clone()),
            (
                "grant_type".into(),
                "urn:ietf:params:oauth:grant-type:device_code".into(),
            ),
        ];
        for (k, v) in &rec.token_extra_fields {
            if let Some(existing) = form.iter_mut().find(|(ek, _)| ek == k) {
                existing.1 = v.clone();
            } else {
                form.push((k.clone(), v.clone()));
            }
        }
        let mut req = http.post(&rec.token_url).form(&form);
        let mut seen_headers: Vec<&str> = Vec::new();
        for (k, v) in rec.token_headers.iter().chain(device_headers.iter()) {
            if seen_headers.iter().any(|s| s.eq_ignore_ascii_case(k)) {
                continue;
            }
            seen_headers.push(k);
            req = req.header(k.as_str(), v.as_str());
        }
        let resp = match req.timeout(Duration::from_secs(20)).send().await {
            Ok(r) => r,
            Err(e) => {
                fail_attempt(
                    &attempts,
                    &aid,
                    &crate::secret::redact_text(&e.to_string()),
                );
                return;
            }
        };
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        match classify_device_poll_response(status, &v, delay_ms, poll_padding_ms) {
            DevicePollOutcome::Token => {
                match token_data_from_response(&v, rec.response_field, rec.label.as_deref()) {
                    Ok(token) => {
                        // Do not persist a token if the attempt was cancelled while the
                        // token request was in flight.
                        let still_active = attempts
                            .lock()
                            .get(&aid)
                            .is_some_and(|r| !r.cancelled && r.status.state == "pending");
                        if !still_active {
                            return;
                        }
                        let headers: HashMap<String, String> =
                            rec.account_extra_headers.into_iter().collect();
                        match vault.save_oauth_account_with_meta(
                            &rec.provider_id,
                            rec.label.as_deref(),
                            &token,
                            rec.account_base_url.as_deref(),
                            (!headers.is_empty()).then_some(&headers),
                        ) {
                            Ok(acc) => {
                                let outcome = {
                                    let mut map = attempts.lock();
                                    match map.get_mut(&aid) {
                                        Some(r) if !r.cancelled && r.status.state == "pending" => {
                                            r.status.state = "complete".into();
                                            r.status.account_id = Some(acc.id.clone());
                                            true
                                        }
                                        _ => false,
                                    }
                                };
                                if !outcome {
                                    let _ = vault.remove_account(&acc.id);
                                }
                            }
                            Err(e) => fail_attempt(&attempts, &aid, &e),
                        }
                    }
                    Err(e) => fail_attempt(&attempts, &aid, &e),
                }
                return;
            }
            DevicePollOutcome::Pending => {}
            DevicePollOutcome::SlowDown { next_delay_ms } => {
                delay_ms = next_delay_ms;
            }
            DevicePollOutcome::Fail(msg) => {
                fail_attempt(&attempts, &aid, &msg);
                return;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use crate::oauth_presets::{oauth_presets_for, TokenResponseField};
    use crate::catalog::is_local_provider_id;

    #[test]
    fn pkce_pair_is_url_safe_and_sha256_valid() {
        let (v, c) = generate_pkce_pair().unwrap();
        assert!(v.len() >= 40 && !v.contains('='));
        assert_eq!(c, b64url(&Sha256::digest(v.as_bytes())));
        let (v2, _) = generate_pkce_pair().unwrap();
        assert_ne!(v, v2);
    }

    #[test]
    fn openrouter_presets_and_authorize_url_builder_match_spec() {
        let presets = oauth_presets_for("openrouter");
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].method_id, "openrouter-pkce");
        assert_eq!(presets[0].flow, "pkce-key-exchange");
        assert_eq!(presets[0].authorize_url.as_deref(), Some("https://openrouter.ai/auth"));
        assert_eq!(
            presets[0].token_url.as_deref(),
            Some("https://openrouter.ai/api/v1/auth/keys")
        );
        let preset = find_preset("openrouter", "openrouter-pkce").unwrap();
        let url = build_pkce_authorize_url(
            preset.info.authorize_url.as_deref().unwrap(),
            None,
            &[],
            "http://127.0.0.1:53123/callback",
            "csrf-token-123",
            "challenge-abc",
            &preset.extra_authorize_params,
            preset.authorize_callback_param,
            preset.authorize_minimal,
        )
        .unwrap();
        let params: HashMap<String, String> = url.query_pairs().into_owned().collect();
        assert_eq!(params.get("callback_url").map(String::as_str), Some("http://127.0.0.1:53123/callback"));
        assert_eq!(params.get("code_challenge").map(String::as_str), Some("challenge-abc"));
        assert_eq!(params.get("code_challenge_method").map(String::as_str), Some("S256"));
        assert_eq!(params.get("key_label").map(String::as_str), Some("SeaVoice"));
        assert_eq!(params.get("state").map(String::as_str), Some("csrf-token-123"));
        assert!(!params.contains_key("client_id"));
        assert_eq!(preset.token_encoding, TokenEncoding::Json);
        assert_eq!(preset.response_field, TokenResponseField::Key);
    }

    #[test]
    fn github_copilot_preset_matches_spec() {
        let presets = oauth_presets_for("github-copilot");
        assert_eq!(presets.len(), 1);
        assert_eq!(presets[0].method_id, "device");
        assert_eq!(presets[0].flow, "device");
        assert_eq!(presets[0].device_url.as_deref(), Some("https://github.com/login/device/code"));
        assert_eq!(presets[0].token_url.as_deref(), Some("https://github.com/login/oauth/access_token"));
        let full = find_preset("github-copilot", "device").unwrap();
        assert_eq!(full.client_id.as_deref(), Some("Ov23li8tweQw6odWQebz"));
    }

    #[test]
    fn device_poll_handles_github_http_200_errors_and_rfc8628() {
        let ok = reqwest::StatusCode::OK;
        let bad = reqwest::StatusCode::BAD_REQUEST;

        // GitHub returns HTTP 200 OK for pending/slow_down/denied/expired.
        assert_eq!(
            classify_device_poll_response(
                ok,
                &json!({"error": "authorization_pending", "error_description": "The authorization request is still pending."}),
                8_000,
                3_000,
            ),
            DevicePollOutcome::Pending
        );
        assert_eq!(
            classify_device_poll_response(
                ok,
                &json!({"error": "slow_down", "interval": 15}),
                8_000,
                3_000,
            ),
            DevicePollOutcome::SlowDown { next_delay_ms: 18_000 }
        );
        assert_eq!(
            classify_device_poll_response(ok, &json!({"error": "slow_down"}), 8_000, 3_000),
            DevicePollOutcome::SlowDown { next_delay_ms: 13_000 }
        );
        assert_eq!(
            classify_device_poll_response(ok, &json!({"error": "access_denied"}), 8_000, 3_000),
            DevicePollOutcome::Fail("Device sign-in access_denied".into())
        );
        assert_eq!(
            classify_device_poll_response(ok, &json!({"error": "expired_token"}), 8_000, 3_000),
            DevicePollOutcome::Fail("Device sign-in expired_token".into())
        );
        match classify_device_poll_response(
            ok,
            &json!({"error": "incorrect_device_code", "error_description": "The device_code provided is not valid."}),
            8_000,
            3_000,
        ) {
            DevicePollOutcome::Fail(msg) => {
                assert!(msg.contains("incorrect_device_code") || msg.contains("not valid"), "unexpected: {msg}");
                assert!(!msg.contains("empty 'access_token'"), "unexpected: {msg}");
            }
            other => panic!("expected Fail, got {other:?}"),
        }

        // RFC 8628 HTTP 400 and successful token response.
        assert_eq!(
            classify_device_poll_response(bad, &json!({"error": "authorization_pending"}), 8_000, 3_000),
            DevicePollOutcome::Pending
        );
        assert_eq!(
            classify_device_poll_response(
                ok,
                &json!({"access_token": "ghu_test_123", "token_type": "bearer", "scope": "read:user"}),
                8_000,
                3_000,
            ),
            DevicePollOutcome::Token
        );
    }

    #[tokio::test]
    async fn device_poll_task_keeps_polling_after_http_200_authorization_pending() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            for body in [
                r#"{"error":"authorization_pending","error_description":"The authorization request is still pending."}"#,
                r#"{"access_token":"ghu_mock_token","token_type":"bearer","scope":"read:user"}"#,
            ] {
                let (mut socket, _) = listener.accept().await.unwrap();
                let mut buf = [0u8; 2048];
                let _ = socket.read(&mut buf).await.unwrap();
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                socket.write_all(resp.as_bytes()).await.unwrap();
                let _ = socket.shutdown().await;
            }
        });

        let tmp = std::env::temp_dir().join(format!(
            "seavoice_oauth_poll_test_{}",
            hex::encode(os_random_bytes(6).unwrap())
        ));
        let _ = std::fs::create_dir_all(&tmp);
        let vault = Arc::new(VaultV2::open(&tmp));
        let attempts = Arc::new(Mutex::new(HashMap::new()));
        let aid = "oauth_test_poll".to_string();
        attempts.lock().insert(
            aid.clone(),
            AttemptRecord {
                status: OAuthAttemptStatus {
                    attempt_id: aid.clone(),
                    provider_id: "github-copilot".into(),
                    state: "pending".into(),
                    authorize_url: "https://github.com/login/device".into(),
                    user_code: Some("1234-5678".into()),
                    redirect_uri: None,
                    error: None,
                    account_id: None,
                },
                provider_id: "github-copilot".into(),
                token_url: format!("http://{addr}/login/oauth/access_token"),
                client_id: "Ov23li8tweQw6odWQebz".into(),
                verifier: String::new(),
                csrf_state: String::new(),
                redirect_uri: String::new(),
                label: Some("GitHub Test".into()),
                cancelled: false,
                token_encoding: TokenEncoding::Form,
                token_extra_fields: vec![],
                token_headers: vec![("Accept".into(), "application/json".into())],
                response_field: TokenResponseField::AccessToken,
                account_base_url: Some("https://api.githubcopilot.com".into()),
                account_extra_headers: vec![],
                cancel_notify: Arc::new(tokio::sync::Notify::new()),
                created_at: Instant::now(),
            },
        );

        device_poll_task(
            attempts.clone(),
            vault.clone(),
            reqwest::Client::new(),
            aid.clone(),
            "dev_code_123".into(),
            10,
            0,
            30,
            vec![("Accept".into(), "application/json".into())],
        )
        .await;

        server.await.unwrap();
        let final_status = attempts.lock().get(&aid).unwrap().status.clone();
        assert_eq!(final_status.state, "complete", "unexpected status: {final_status:?}");
        assert!(final_status.account_id.is_some());
        let acc_id = final_status.account_id.unwrap();
        let cred = vault.get_account_credential(&acc_id).unwrap();
        assert_eq!(cred.oauth.unwrap().access, "ghu_mock_token");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn local_provider_filter_matches_spec() {
        assert!(is_local_provider_id("ollama") && is_local_provider_id("lmstudio"));
        assert!(!is_local_provider_id("ollama-cloud") && !is_local_provider_id("openrouter"));
    }

    #[test]
    fn extract_access_token_supports_key_and_api_key_fields() {
        assert_eq!(
            extract_access_token(&json!({"key": "sk-or-test"})).as_deref(),
            Some("sk-or-test")
        );
        assert_eq!(
            extract_access_token(&json!({"api_key": "poe-test"})).as_deref(),
            Some("poe-test")
        );
        assert_eq!(
            extract_access_token(&json!({"access_token": "tok-test"})).as_deref(),
            Some("tok-test")
        );
        assert_eq!(extract_access_token(&json!({})), None);
        let token = token_data_from_response(
            &json!({"key": "sk-or-test", "expires_in": 3600}),
            TokenResponseField::Key,
            Some("Default"),
        )
        .unwrap();
        assert_eq!(token.access, "sk-or-test");
        assert!(token.expires_at_ms > unix_ms());
    }

    #[test]
    fn invalid_grant_detection_is_structured_only() {
        assert!(is_invalid_grant(r#"{"error":"invalid_grant"}"#));
        assert!(!is_invalid_grant(r#"{"error":"temporarily_unavailable"}"#));
        assert!(!is_invalid_grant("rate limit exceeded"));
        assert!(constant_time_eq("abc", "abc"));
        assert!(!constant_time_eq("abc", "abd"));
        assert!(!constant_time_eq("abc", "abcd"));
    }

    #[test]
    fn codex_jwt_and_copilot_token_helpers_work() {
        let payload = b64url(br#"{"https://api.openai.com/auth":{"chatgpt_account_id":"acct_12345"}}"#);
        let jwt = format!("header.{payload}.sig");
        assert_eq!(extract_chatgpt_account_id_from_jwt(&jwt).as_deref(), Some("acct_12345"));

        let org_payload = b64url(br#"{"organizations":[{"id":"org_999"}]}"#);
        let org_jwt = format!("header.{org_payload}.sig");
        assert_eq!(extract_chatgpt_account_id_from_jwt(&org_jwt).as_deref(), Some("org_999"));
        assert_eq!(extract_chatgpt_account_id_from_jwt("not-a-jwt"), None);

        assert!(is_chatgpt_codex_base_url("https://chatgpt.com/backend-api/codex"));
        assert!(is_chatgpt_codex_base_url("https://chatgpt.com/backend-api/codex/"));
        assert!(!is_chatgpt_codex_base_url("https://api.openai.com/v1"));

        assert!(is_openai_platform_default(None));
        assert!(is_openai_platform_default(Some("https://api.openai.com/v1")));
        assert!(!is_openai_platform_default(Some("https://chatgpt.com/backend-api/codex")));
        assert!(!is_openai_platform_default(Some("https://proxy.example.com/v1")));

        assert!(is_raw_github_oauth_token("ghu_abc123"));
        assert!(is_raw_github_oauth_token("gho_xyz789"));
        assert!(!is_raw_github_oauth_token("tid=short_lived_session_token"));
    }

    #[tokio::test]
    async fn loopback_http_response_is_actually_written() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 1024];
            let _ = socket.read(&mut buf).await.unwrap();
            write_http_response(&mut socket, "200 OK", "<h1>ok</h1>").await;
        });
        let mut client = tokio::net::TcpStream::connect(addr).await.unwrap();
        client
            .write_all(b"GET /callback HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n")
            .await
            .unwrap();
        let mut out = Vec::new();
        client.read_to_end(&mut out).await.unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"), "unexpected response: {text:?}");
        assert!(text.contains("Content-Length: 11\r\n"));
        assert!(text.ends_with("<h1>ok</h1>"), "unexpected body: {text:?}");
        server.await.unwrap();
    }
}
