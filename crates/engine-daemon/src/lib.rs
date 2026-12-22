//! SeaVoice Engine Daemon:
//! - Local Axum HTTP + SSE server (OBS Browser Source with RTL dir="auto", LAN Companion, REST API)
//! - DNS-rebinding host guard
//! - Read-only MCP (Model Context Protocol) JSON-RPC stdio server (`seavoice mcp`)

use axum::{
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{
        sse::{Event, KeepAlive, Sse},
        Html, IntoResponse, Json,
    },
    routing::{get, post},
    Router,
};
use engine_native_win::{default_app_rules, AppAwareRule};
use engine_storage::{render_markdown, SeaVoiceStore};
use futures_util::stream::Stream;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    convert::Infallible,
    io::{BufRead, Write},
    net::SocketAddr,
    path::PathBuf,
    sync::Arc,
    time::Duration,
};
use tokio::sync::broadcast;
use tokio_stream::{wrappers::BroadcastStream, StreamExt};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveSubtitleLine {
    pub id: u64,
    pub speaker: String,
    pub original: String,
    pub translation: String,
    pub lang: String,
    pub partial: bool,
}

pub struct DaemonState {
    pub store: Mutex<SeaVoiceStore>,
    pub tx: broadcast::Sender<LiveSubtitleLine>,
    pub recent: Mutex<Vec<LiveSubtitleLine>>,
    pub app_rules: Mutex<Vec<AppAwareRule>>,
    pub allow_lan: bool,
}

impl DaemonState {
    pub fn new(db_path: Option<PathBuf>, allow_lan: bool) -> Result<Arc<Self>, engine_storage::StorageError> {
        let store = match db_path {
            Some(p) => SeaVoiceStore::open(p)?,
            None => SeaVoiceStore::open_in_memory()?,
        };
        let (tx, _) = broadcast::channel(64);
        Ok(Arc::new(Self {
            store: Mutex::new(store),
            tx,
            recent: Mutex::new(Vec::new()),
            app_rules: Mutex::new(default_app_rules()),
            allow_lan,
        }))
    }
}

pub fn host_allowed(host: Option<&str>, allow_lan: bool) -> bool {
    let Some(raw) = host else { return false };
    let name = raw.split(':').next().unwrap_or("").trim().to_ascii_lowercase();
    if matches!(name.as_str(), "127.0.0.1" | "localhost" | "[::1]" | "::1") {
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

const OBS_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>SeaVoice OBS Subtitles</title>
<style>
  html, body { margin: 0; padding: 0; background: transparent; overflow: hidden;
    font-family: "Vazirmatn", "Segoe UI", system-ui, sans-serif; }
  #subs { position: fixed; inset: auto 24px 24px 24px; display: flex; flex-direction: column; gap: 8px; }
  .line { padding: 10px 16px; border-radius: 14px; background: rgba(23,21,18,0.72);
    border: 1px solid rgba(174,233,224,0.35); color: #f8fafc; text-shadow: 0 2px 6px rgba(0,0,0,0.65); }
  .orig { font-size: 16px; opacity: 0.85; unicode-bidi: plaintext; }
  .trans { font-size: 24px; font-weight: 700; color: #d7f8f2; unicode-bidi: plaintext; margin-top: 3px; }
</style>
</head>
<body>
<div id="subs"></div>
<script>
const root = document.getElementById("subs");
const items = [];
function render() {
  root.innerHTML = items.slice(-3).map(it =>
    `<div class="line"><div class="orig" dir="auto">${it.original || ""}</div><div class="trans" dir="auto">${it.translation || ""}</div></div>`
  ).join("");
}
fetch("/api/state").then(r => r.json()).then(d => { items.push(...(d.lines || [])); render(); });
const es = new EventSource("/api/events");
es.onmessage = (e) => {
  const it = JSON.parse(e.data);
  const idx = items.findIndex(x => x.id === it.id);
  if (idx >= 0) items[idx] = it; else items.push(it);
  render();
};
</script>
</body>
</html>"#;

fn check_host(headers: &HeaderMap, allow_lan: bool) -> Result<(), StatusCode> {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    if host_allowed(host, allow_lan) {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

async fn obs_page(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Html(OBS_HTML).into_response()
}

async fn api_health(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(json!({ "ok": true, "service": "seavoice-daemon", "version": env!("CARGO_PKG_VERSION") })).into_response()
}

async fn api_state(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let lines = st.recent.lock().clone();
    Json(json!({ "lines": lines })).into_response()
}

async fn api_publish(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(line): Json<LiveSubtitleLine>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    {
        let mut recent = st.recent.lock();
        if let Some(slot) = recent.iter_mut().find(|l| l.id == line.id) {
            *slot = line.clone();
        } else {
            recent.push(line.clone());
            if recent.len() > 25 {
                let overflow = recent.len() - 25;
                recent.drain(0..overflow);
            }
        }
    }
    let _ = st.tx.send(line);
    StatusCode::ACCEPTED.into_response()
}

async fn api_events(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let rx = st.tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(line) => serde_json::to_string(&line)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

#[derive(Deserialize)]
struct SearchParams {
    q: String,
    limit: Option<usize>,
}

async fn api_sessions(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let sessions = st.store.lock().list_sessions(50).unwrap_or_default();
    Json(json!({ "sessions": sessions })).into_response()
}

async fn api_search(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(p): Query<SearchParams>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let hits = st
        .store
        .lock()
        .search_bm25(&p.q, p.limit.unwrap_or(25))
        .unwrap_or_default();
    Json(json!({ "hits": hits })).into_response()
}

async fn api_app_rules(State(st): State<Arc<DaemonState>>, headers: HeaderMap) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(json!({ "rules": st.app_rules.lock().clone() })).into_response()
}

pub fn build_router(state: Arc<DaemonState>) -> Router {
    Router::new()
        .route("/", get(obs_page))
        .route("/api/health", get(api_health))
        .route("/api/state", get(api_state))
        .route("/api/publish", post(api_publish))
        .route("/api/events", get(api_events))
        .route("/api/sessions", get(api_sessions))
        .route("/api/search", get(api_search))
        .route("/api/app-rules", get(api_app_rules))
        .with_state(state)
}

pub async fn serve(addr: SocketAddr, state: Arc<DaemonState>) -> std::io::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, build_router(state)).await
}

// ── Read-Only MCP (Model Context Protocol) JSON-RPC 2.0 Handler (Hex pattern) ──

pub fn handle_mcp_request(store: &SeaVoiceStore, req: &Value) -> Value {
    let id = req.get("id").cloned().unwrap_or(Value::Null);
    let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
    match method {
        "initialize" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "protocolVersion": "2024-11-05",
                "serverInfo": { "name": "seavoice", "version": env!("CARGO_PKG_VERSION") },
                "capabilities": { "tools": {} }
            }
        }),
        "tools/list" => json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "tools": [
                    { "name": "list_sessions", "description": "List recorded SeaVoice sessions and meetings", "inputSchema": { "type": "object", "properties": { "limit": { "type": "integer" } } } },
                    { "name": "search_transcripts", "description": "BM25 full-text search across original & translated transcripts", "inputSchema": { "type": "object", "required": ["query"], "properties": { "query": { "type": "string" }, "limit": { "type": "integer" } } } },
                    { "name": "get_transcript", "description": "Get full Markdown transcript with chapters & You/Them turns", "inputSchema": { "type": "object", "required": ["session_id"], "properties": { "session_id": { "type": "integer" } } } }
                ]
            }
        }),
        "tools/call" => {
            let params = req.get("params").cloned().unwrap_or(json!({}));
            let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
            let args = params.get("arguments").cloned().unwrap_or(json!({}));
            let text = match name {
                "list_sessions" => {
                    let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                    serde_json::to_string_pretty(&store.list_sessions(lim).unwrap_or_default()).unwrap_or_default()
                }
                "search_transcripts" => {
                    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                    let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                    serde_json::to_string_pretty(&store.search_bm25(q, lim).unwrap_or_default()).unwrap_or_default()
                }
                "get_transcript" => {
                    let sid = args.get("session_id").and_then(|v| v.as_i64()).unwrap_or(0);
                    let entries = store.get_entries(sid).unwrap_or_default();
                    let chapters = store.get_chapters(sid).unwrap_or_default();
                    render_markdown(&format!("Session #{sid}"), &entries, &chapters)
                }
                other => format!("Unknown tool: {other}"),
            };
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": { "content": [{ "type": "text", "text": text }] }
            })
        }
        _ => json!({
            "jsonrpc": "2.0",
            "id": id,
            "error": { "code": -32601, "message": format!("Method not found: {method}") }
        }),
    }
}

pub fn run_mcp_stdio(store: &SeaVoiceStore) -> std::io::Result<()> {
    let stdin = std::io::stdin();
    let mut stdout = std::io::stdout().lock();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(val) = serde_json::from_str::<Value>(&line) {
            if val.get("id").is_none() {
                continue; // notification
            }
            let resp = handle_mcp_request(store, &val);
            writeln!(stdout, "{resp}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_guard_blocks_dns_rebinding() {
        assert!(host_allowed(Some("127.0.0.1:8787"), false));
        assert!(host_allowed(Some("localhost:8787"), false));
        assert!(!host_allowed(Some("evil.example.com"), false));
        assert!(!host_allowed(Some("192.168.1.25:8787"), false));
        assert!(host_allowed(Some("192.168.1.25:8787"), true));
    }

    #[test]
    fn mcp_stdio_tools_search_and_return_markdown() {
        let store = SeaVoiceStore::open_in_memory().unwrap();
        let sid = store.new_session("Architecture Review", "meetings", 500.0).unwrap();
        store
            .add_entry(sid, 501.0, 2.0, "you", "fa", "تست سیستم MCP", "Testing MCP server")
            .unwrap();

        let list = handle_mcp_request(&store, &json!({"jsonrpc":"2.0","id":1,"method":"tools/list"}));
        assert_eq!(list["result"]["tools"].as_array().unwrap().len(), 3);

        let search = handle_mcp_request(
            &store,
            &json!({"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"search_transcripts","arguments":{"query":"MCP"}}}),
        );
        let body = search["result"]["content"][0]["text"].as_str().unwrap();
        assert!(body.contains("تست سیستم MCP"));
    }
}
