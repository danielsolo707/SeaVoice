//! Split out of `lib.rs` (mechanical move, no logic changes).

use super::*;

pub fn host_allowed(host: Option<&str>, allow_lan: bool) -> bool {
    let Some(raw) = host else { return false };
    let trimmed = raw.trim().to_ascii_lowercase();
    let name = if let Some(v6) = trimmed.strip_prefix('[') {
        match v6.split_once(']') {
            Some((addr, rest)) if rest.is_empty() || rest.starts_with(':') => addr,
            _ => return false,
        }
    } else if trimmed == "::1" {
        "::1"
    } else {
        trimmed.split(':').next().unwrap_or("")
    };
    if matches!(name, "127.0.0.1" | "localhost" | "::1") {
        return true;
    }
    if allow_lan {
        if let Ok(ip) = name.parse::<std::net::IpAddr>() {
            return match ip {
                std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback(),
                std::net::IpAddr::V6(v6) => v6.is_loopback(),
            };
        }
    }
    false
}

// ── Daemon request guard (audit 2026-12-23, critical findings 1-3) ──
//
// Threat model: the daemon listens on 127.0.0.1, but any web page the user
// opens can still POST to it. Host checks do not stop that (the browser
// sends the correct Host itself). Three layers close it:
//   1. Origin allowlist — only the Tauri webview, localhost dev servers,
//      the daemon's own OBS/companion pages, and (with --allow-lan) private
//      LAN origins may talk to the API at all.
//   2. Sec-Fetch-Site: cross-site requests without an allowlisted Origin
//      are rejected outright.
//   3. A per-install random token (stored in the data dir, handed to the
//      Tauri UI over IPC only) is required on every mutating request.

pub const DAEMON_TOKEN_HEADER: &str = "x-seavoice-token";

pub(crate) fn daemon_token_path(data_dir: &std::path::Path) -> PathBuf {
    data_dir.join("daemon-token.txt")
}

/// Load the per-install daemon token, creating it from OS randomness on
/// first run. Falls back to an ephemeral token if the file cannot be
/// written (auth still enforced; only persistence is lost).
pub fn load_or_create_daemon_token(data_dir: &std::path::Path) -> String {
    let path = daemon_token_path(data_dir);
    if let Ok(existing) = std::fs::read_to_string(&path) {
        let token = existing.trim().to_string();
        if token.len() >= 32 && token.chars().all(|c| c.is_ascii_hexdigit()) {
            return token;
        }
    }
    let bytes = engine_native_win::os_random_bytes(32).unwrap_or_else(|_| {
        // Last-resort entropy mix; still per-install and unguessable from
        // a web page, but OS RNG above is the expected path.
        let seed = format!("{}:{}:{:?}", std::process::id(), unix_now(), data_dir);
        let mut out = Vec::with_capacity(32);
        let mut acc = seed.into_bytes();
        while out.len() < 32 {
            acc = acc
                .iter()
                .map(|b| b.wrapping_mul(31).wrapping_add(17))
                .collect();
            out.extend_from_slice(&acc);
        }
        out.truncate(32);
        out
    });
    let token: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
    let _ = std::fs::create_dir_all(data_dir);
    if std::fs::write(&path, &token).is_ok() {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
        }
    }
    token
}

pub(crate) fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// Origins allowed to call the daemon API. `None` (no Origin header, e.g.
/// curl or the OBS page's same-origin fetch in some browsers) is handled by
/// the caller; this only judges a present Origin value.
pub fn origin_allowed(origin: &str, allow_lan: bool) -> bool {
    let origin = origin.trim().to_ascii_lowercase();
    // Tauri webview origins (Windows / macOS-Linux) and the custom scheme.
    if matches!(
        origin.as_str(),
        "http://tauri.localhost" | "https://tauri.localhost" | "tauri://localhost"
    ) {
        return true;
    }
    let Some(rest) = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
    else {
        return false;
    };
    // Origin is scheme://host[:port] with no path; reject anything else.
    if rest.contains('/') || rest.contains('@') {
        return false;
    }
    let host = if let Some(v6) = rest.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        rest.split(':').next().unwrap_or("")
    };
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return true;
    }
    if allow_lan {
        if let Ok(ip) = host.parse::<std::net::IpAddr>() {
            return match ip {
                std::net::IpAddr::V4(v4) => v4.is_private() || v4.is_loopback(),
                std::net::IpAddr::V6(v6) => v6.is_loopback(),
            };
        }
    }
    false
}

pub(crate) fn request_has_valid_token(headers: &HeaderMap, expected: &str) -> bool {
    if let Some(v) = headers
        .get(DAEMON_TOKEN_HEADER)
        .and_then(|v| v.to_str().ok())
    {
        if constant_time_eq(v.trim().as_bytes(), expected.as_bytes()) {
            return true;
        }
    }
    if let Some(v) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
    {
        if let Some(bearer) = v.strip_prefix("Bearer ") {
            return constant_time_eq(bearer.trim().as_bytes(), expected.as_bytes());
        }
    }
    false
}

pub(crate) fn is_mutating(method: &Method) -> bool {
    matches!(
        *method,
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    )
}

pub(crate) fn query_token_matches(uri: &axum::http::Uri, expected: &str) -> bool {
    let Some(query) = uri.query() else {
        return false;
    };
    for pair in query.split('&') {
        if let Some((k, v)) = pair.split_once('=') {
            if k == "token" && constant_time_eq(v.trim().as_bytes(), expected.as_bytes()) {
                return true;
            }
        }
    }
    false
}

/// Read endpoints exposing personal transcripts, local paths, vault metadata,
/// or the ephemeral LAN room token always require the per-install daemon token.
fn is_sensitive_read_path(path: &str) -> bool {
    matches!(
        path,
        "/api/qr"
            | "/api/sessions"
            | "/api/search"
            | "/api/live/export"
            | "/api/vault/providers"
            | "/api/vault/v2/accounts"
            | "/api/providers/custom"
            | "/api/providers/config/export"
            | "/api/usage/summary"
            | "/api/usage/events"
            | "/api/models/prefs"
            | "/api/diagnostics/logs"
            | "/api/media/file"
            | "/api/pipeline/config"
            | "/api/pipeline/diagnostics"
            | "/api/models/found"
            | "/api/models/manager"
            | "/api/catalog/providers"
            | "/api/catalog/models/search"
            | "/api/local/providers"
            | "/api/stream"
            | "/api/providers/events"
            | "/api/models/progress"
            | "/mcp"
            | "/api/mcp/info"
            | "/api/mcp/self-check"
    ) || path.starts_with("/api/sessions/")
        || path.starts_with("/api/catalog/providers/")
        || path.starts_with("/api/oauth/status/")
}

fn is_companion_live_path(path: &str) -> bool {
    matches!(path, "/api/state" | "/api/events" | "/api/room/translate")
}

/// Router-wide guard; see the threat-model comment above.
pub(crate) async fn daemon_guard(
    State(st): State<Arc<DaemonState>>,
    req: Request,
    next: Next,
) -> Response {
    // CORS preflight is answered by the CORS layer with the same origin
    // allowlist; do not block it here or the Tauri UI cannot call us.
    if req.method() == Method::OPTIONS {
        return next.run(req).await;
    }
    let headers = req.headers();
    let origin = headers.get(header::ORIGIN).and_then(|v| v.to_str().ok());
    if let Some(origin) = origin {
        if !origin_allowed(origin, st.allow_lan) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "ok": false, "error": "origin not allowed" })),
            )
                .into_response();
        }
    }
    let sec_fetch_site = headers
        .get("sec-fetch-site")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if sec_fetch_site == "cross-site" && origin.is_none() {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "cross-site request blocked" })),
        )
            .into_response();
    }
    // EventSource cannot attach custom request headers, so the authenticated desktop
    // uses the per-install token in the query string on these three GET-only streams.
    // Do not accept query tokens on ordinary API routes (they can leak via URLs/logs).
    let event_stream_token = req.method() == Method::GET
        && matches!(
            req.uri().path(),
            "/api/stream" | "/api/providers/events" | "/api/models/progress"
        )
        && query_token_matches(req.uri(), &st.auth_token);
    let has_daemon_token = request_has_valid_token(headers, &st.auth_token) || event_stream_token;
    if is_mutating(req.method()) && !has_daemon_token {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "ok": false,
                "error": "daemon token required: mutating endpoints need the per-install X-SeaVoice-Token header"
            })),
        )
            .into_response();
    }
    let path = req.uri().path();
    // Local Streamable HTTP MCP (`/mcp`) and MCP management APIs are strictly loopback-only,
    // even when the daemon runs with `--allow-lan` for mobile QR companions.
    if path == "/mcp" || path.starts_with("/api/mcp/") {
        let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
        if !host_allowed(host, false) {
            return (
                StatusCode::FORBIDDEN,
                Json(json!({ "ok": false, "error": "MCP endpoints are strictly localhost-only" })),
            )
                .into_response();
        }
        if let Some(origin) = origin {
            if !origin_allowed(origin, false) {
                return (
                    StatusCode::FORBIDDEN,
                    Json(json!({ "ok": false, "error": "MCP endpoint rejected non-loopback Origin" })),
                )
                    .into_response();
            }
        }
    }
    if is_sensitive_read_path(path) && !has_daemon_token {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({
                "ok": false,
                "error": "daemon token required for sensitive read endpoint"
            })),
        )
            .into_response();
    }
    if st.allow_lan && !matches!(path, "/" | "/api/health") && !has_daemon_token {
        let allowed_companion =
            is_companion_live_path(path) && query_token_matches(req.uri(), &st.room_token);
        if !allowed_companion {
            return (
                StatusCode::UNAUTHORIZED,
                Json(json!({
                    "ok": false,
                    "error": "valid daemon or QR room token required in LAN mode"
                })),
            )
                .into_response();
        }
    }
    next.run(req).await
}

/// True when `candidate` is the configured worker endpoint, i.e. the one
/// address the stored worker token was issued for.
#[cfg(test)]
pub(crate) fn same_worker_endpoint(candidate: &str, configured: &str) -> bool {
    candidate
        .trim()
        .trim_end_matches('/')
        .eq_ignore_ascii_case(configured.trim().trim_end_matches('/'))
}

/// Reject proxy targets that are never a legitimate worker: non-http(s)
/// schemes, cloud metadata endpoints, and link-local addresses (SSRF).
#[cfg(test)]
pub(crate) fn worker_target_blocked(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    let Some(rest) = lower
        .strip_prefix("http://")
        .or_else(|| lower.strip_prefix("https://"))
    else {
        return true;
    };
    let host = if let Some(v6) = rest.strip_prefix('[') {
        v6.split(']').next().unwrap_or("")
    } else {
        rest.split(['/', ':', '?', '#']).next().unwrap_or("")
    };
    if host == "metadata.google.internal" || host == "metadata" {
        return true;
    }
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        match ip {
            std::net::IpAddr::V4(v4) => v4.is_link_local() || v4.is_unspecified(),
            std::net::IpAddr::V6(v6) => {
                v6.is_unspecified() || (v6.segments()[0] & 0xffc0) == 0xfe80
            }
        }
    } else {
        false
    }
}
