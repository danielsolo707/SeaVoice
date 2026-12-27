//! Daemon MCP integration:
//! - Backward-compatible re-exports delegating to `engine-mcp`
//! - Opt-in localhost-only Streamable HTTP MCP endpoint (`/mcp`) with live subtitle snapshots
//! - Authenticated Desktop Settings helpers (`/api/mcp/info`, `/api/mcp/http-toggle`, `/api/mcp/self-check`)

use super::*;
use axum::body::Bytes;
use engine_mcp::{
    handle_single_request, run_self_check, run_stdio, LiveLineSnapshot, LiveSnapshot, McpContext,
    McpServer, ERR_INVALID_REQUEST, ERR_PARSE, LATEST_PROTOCOL_VERSION, MAX_RPC_LINE_BYTES,
    SUPPORTED_PROTOCOL_VERSIONS,
};
use std::collections::HashSet;

pub fn handle_mcp_request(store: &SeaVoiceStore, req: &Value) -> Value {
    handle_mcp_request_with_providers(store, None, None, req)
}

pub fn handle_mcp_request_with_providers(
    store: &SeaVoiceStore,
    catalog: Option<&engine_providers::CatalogStore>,
    vault_v2: Option<&engine_providers::VaultV2>,
    req: &Value,
) -> Value {
    let connected: HashSet<String> = vault_v2
        .map(|v| {
            v.list_accounts(None)
                .into_iter()
                .map(|a| engine_providers::canonical_provider_alias(&a.provider_id))
                .collect()
        })
        .unwrap_or_default();
    let ctx = McpContext {
        store: Some(store),
        catalog,
        connected_providers: &connected,
        models_root: None,
        live_snapshot: None,
        privacy_mode: false,
    };
    handle_single_request(&ctx, req)
}

pub fn run_mcp_stdio(store: &SeaVoiceStore) -> std::io::Result<()> {
    run_mcp_stdio_with_providers(store, None, None)
}

pub fn run_mcp_stdio_with_providers(
    store: &SeaVoiceStore,
    catalog: Option<&engine_providers::CatalogStore>,
    vault_v2: Option<&engine_providers::VaultV2>,
) -> std::io::Result<()> {
    let connected: HashSet<String> = vault_v2
        .map(|v| {
            v.list_accounts(None)
                .into_iter()
                .map(|a| engine_providers::canonical_provider_alias(&a.provider_id))
                .collect()
        })
        .unwrap_or_default();
    let ctx = McpContext {
        store: Some(store),
        catalog,
        connected_providers: &connected,
        models_root: None,
        live_snapshot: None,
        privacy_mode: false,
    };
    run_stdio(&ctx)
}

fn capture_live_snapshot(st: &DaemonState) -> LiveSnapshot {
    let (listening, paused, capture_mode, active_session_id) = {
        let cap = st.capture.lock();
        let active = cap.loopback.is_some() || cap.mic.is_some() || {
            #[cfg(windows)]
            {
                cap.process_loopback.is_some()
            }
            #[cfg(not(windows))]
            {
                false
            }
        };
        (
            active,
            cap.paused,
            cap.capture_mode.clone(),
            cap.active_session_id,
        )
    };
    let (source_lang, target_lang) = {
        let cfg = st.pipeline_cfg.lock();
        (cfg.asr_language.clone(), cfg.target_language.clone())
    };
    let recent_lines: Vec<LiveLineSnapshot> = st
        .recent
        .lock()
        .iter()
        .map(|l| LiveLineSnapshot {
            id: l.id,
            speaker: l.speaker.clone(),
            original: l.original.clone(),
            translation: l.translation.clone(),
            lang: l.lang.clone(),
            partial: l.partial,
        })
        .collect();
    LiveSnapshot {
        listening,
        paused,
        capture_mode,
        active_session_id,
        source_lang,
        target_lang,
        recent_lines,
    }
}

fn resolve_cli_executable_path() -> String {
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for candidate in ["seavoice-cli.exe", "seavoice.exe", "seavoice-cli", "seavoice"] {
                let p = dir.join(candidate);
                if p.is_file() {
                    return p.to_string_lossy().into_owned();
                }
            }
        }
    }
    "seavoice-cli.exe".into()
}

/// Opt-in localhost-only Streamable HTTP MCP endpoint (`POST /mcp`).
/// Strictly requires daemon Bearer/header auth + loopback Host/Origin + `mcp_http_enabled == true`.
pub(crate) async fn api_mcp_http_post(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !host_allowed(
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
        false,
    ) {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({ "ok": false, "error": "MCP HTTP endpoint is strictly localhost-only" })),
        )
            .into_response();
    }

    let (enabled, privacy_mode) = {
        let cfg = st.pipeline_cfg.lock();
        (cfg.mcp_http_enabled, cfg.privacy_mode)
    };
    if !enabled {
        return (
            StatusCode::FORBIDDEN,
            Json(json!({
                "ok": false,
                "error": "Local Streamable HTTP MCP is disabled. Enable it in Settings -> System & Integrations or start the daemon with --enable-http-mcp."
            })),
        )
            .into_response();
    }

    if let Some(raw_ver) = headers
        .get("mcp-protocol-version")
        .and_then(|v| v.to_str().ok())
    {
        let trimmed = raw_ver.trim();
        if !trimmed.is_empty() && !SUPPORTED_PROTOCOL_VERSIONS.contains(&trimmed) {
            return (
                StatusCode::BAD_REQUEST,
                Json(engine_mcp::protocol::rpc_error(
                    Value::Null,
                    ERR_INVALID_REQUEST,
                    format!(
                        "Unsupported MCP-Protocol-Version '{trimmed}'. Supported: {}",
                        SUPPORTED_PROTOCOL_VERSIONS.join(", ")
                    ),
                    None,
                )),
            )
                .into_response();
        }
    }

    if body.len() > MAX_RPC_LINE_BYTES {
        return (
            StatusCode::PAYLOAD_TOO_LARGE,
            Json(engine_mcp::protocol::rpc_error(
                Value::Null,
                ERR_PARSE,
                format!("Request body exceeds maximum size of {MAX_RPC_LINE_BYTES} bytes"),
                None,
            )),
        )
            .into_response();
    }

    let req: Value = match serde_json::from_slice(&body) {
        Ok(v) => v,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(engine_mcp::protocol::rpc_error(
                    Value::Null,
                    ERR_PARSE,
                    format!("Parse error: {e}"),
                    None,
                )),
            )
                .into_response();
        }
    };

    let live_snapshot = capture_live_snapshot(&st);
    let connected: HashSet<String> = engine_providers::read_connected_provider_ids_readonly(&st.data_dir);
    let models_root = st.models.root().to_path_buf();

    let mut server = McpServer::new();
    let resp_opt = {
        let store = st.store.lock();
        let ctx = McpContext {
            store: Some(&store),
            catalog: Some(st.catalog.as_ref()),
            connected_providers: &connected,
            models_root: Some(models_root.as_path()),
            live_snapshot: Some(live_snapshot),
            privacy_mode,
        };
        server.handle_request(&ctx, &req)
    };

    let negotiated = server.protocol_version;
    match resp_opt {
        None => {
            let mut resp = StatusCode::ACCEPTED.into_response();
            resp.headers_mut().insert(
                HeaderName::from_static("mcp-protocol-version"),
                HeaderValue::from_static(negotiated),
            );
            resp
        }
        Some(val) => {
            let mut resp = (StatusCode::OK, Json(val)).into_response();
            resp.headers_mut().insert(
                HeaderName::from_static("mcp-protocol-version"),
                HeaderValue::from_static(negotiated),
            );
            resp
        }
    }
}

pub(crate) async fn api_mcp_http_get() -> impl IntoResponse {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST, DELETE")],
        Json(json!({
            "ok": false,
            "error": "Stateless Streamable HTTP MCP accepts POST JSON-RPC requests on /mcp"
        })),
    )
}

pub(crate) async fn api_mcp_http_delete() -> impl IntoResponse {
    Json(json!({ "ok": true, "stateless": true }))
}

/// Authenticated Desktop UI metadata endpoint (`GET /api/mcp/info`).
/// Never returns raw daemon tokens or vault secrets.
pub(crate) async fn api_mcp_info(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !host_allowed(
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
        false,
    ) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let port = *st.port.lock();
    let http_enabled = st.pipeline_cfg.lock().mcp_http_enabled;
    let cli_path = resolve_cli_executable_path();
    let http_url = format!("http://127.0.0.1:{port}/mcp");
    let tools = engine_mcp::tools::tool_definitions();
    let resources = engine_mcp::resources::resource_definitions();
    let templates = engine_mcp::resources::resource_template_definitions();
    let prompts = engine_mcp::prompts::prompt_definitions();

    let stdio_entry = json!({
        "command": cli_path,
        "args": ["mcp"]
    });
    let claude_desktop_config = json!({
        "mcpServers": {
            "seavoice": stdio_entry
        }
    });
    let vscode_config = json!({
        "servers": {
            "seavoice": {
                "type": "stdio",
                "command": cli_path,
                "args": ["mcp"]
            }
        }
    });
    let http_config = json!({
        "mcpServers": {
            "seavoice-live": {
                "url": http_url,
                "headers": {
                    "Authorization": "Bearer <PASTE_TOKEN_FROM_LOCALAPPDATA_SEAVOICE_DAEMON_TOKEN_TXT>"
                }
            }
        }
    });

    Json(json!({
        "ok": true,
        "read_only": true,
        "protocol_version": LATEST_PROTOCOL_VERSION,
        "supported_protocol_versions": SUPPORTED_PROTOCOL_VERSIONS,
        "server_version": env!("CARGO_PKG_VERSION"),
        "cli_path": cli_path,
        "http_enabled": http_enabled,
        "http_url": http_url,
        "tool_count": tools.len(),
        "resource_count": resources.len(),
        "resource_template_count": templates.len(),
        "prompt_count": prompts.len(),
        "tools": tools.iter().map(|t| json!({
            "name": t.name,
            "title": t.title,
            "description": t.description,
            "annotations": t.annotations,
        })).collect::<Vec<_>>(),
        "configs": {
            "claude_desktop": serde_json::to_string_pretty(&claude_desktop_config).unwrap_or_default(),
            "cursor": serde_json::to_string_pretty(&claude_desktop_config).unwrap_or_default(),
            "vscode": serde_json::to_string_pretty(&vscode_config).unwrap_or_default(),
            "http_streamable": serde_json::to_string_pretty(&http_config).unwrap_or_default(),
        }
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct McpHttpToggleReq {
    pub enabled: bool,
}

/// Authenticated Desktop UI toggle for opt-in Streamable HTTP `/mcp`.
pub(crate) async fn api_mcp_http_toggle(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<McpHttpToggleReq>,
) -> impl IntoResponse {
    if !host_allowed(
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
        false,
    ) {
        return StatusCode::FORBIDDEN.into_response();
    }
    {
        let mut cfg = st.pipeline_cfg.lock();
        cfg.mcp_http_enabled = req.enabled;
    }
    save_persisted_settings(&st);
    st.log_event(
        "info",
        "mcp",
        if req.enabled {
            "Local Streamable HTTP MCP (/mcp) enabled (localhost + Bearer token required)"
        } else {
            "Local Streamable HTTP MCP (/mcp) disabled"
        },
        None,
        None,
    );
    Json(json!({ "ok": true, "http_enabled": req.enabled })).into_response()
}

/// Authenticated Desktop UI live MCP protocol & annotation self-check (`POST /api/mcp/self-check`).
pub(crate) async fn api_mcp_self_check(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if !host_allowed(
        headers.get(header::HOST).and_then(|v| v.to_str().ok()),
        false,
    ) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let live_snapshot = capture_live_snapshot(&st);
    let privacy_mode = st.pipeline_cfg.lock().privacy_mode;
    let connected = engine_providers::read_connected_provider_ids_readonly(&st.data_dir);
    let models_root = st.models.root().to_path_buf();
    let report = {
        let store = st.store.lock();
        let ctx = McpContext {
            store: Some(&store),
            catalog: Some(st.catalog.as_ref()),
            connected_providers: &connected,
            models_root: Some(models_root.as_path()),
            live_snapshot: Some(live_snapshot),
            privacy_mode,
        };
        run_self_check(&ctx)
    };
    Json(report).into_response()
}
