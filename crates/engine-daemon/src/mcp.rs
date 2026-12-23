//! Split out of `lib.rs` (mechanical move, no logic changes).

use super::*;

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
                    serde_json::to_string_pretty(&store.list_sessions(lim).unwrap_or_default())
                        .unwrap_or_default()
                }
                "search_transcripts" => {
                    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                    let lim = args.get("limit").and_then(|v| v.as_u64()).unwrap_or(20) as usize;
                    serde_json::to_string_pretty(&store.search_bm25(q, lim).unwrap_or_default())
                        .unwrap_or_default()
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
                continue;
            }
            let resp = handle_mcp_request(store, &val);
            writeln!(stdout, "{resp}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}
