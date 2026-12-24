//! Read-only MCP (Model Context Protocol) JSON-RPC 2.0 handler.
//! Zero API keys or secrets are ever returned by any tool.

use super::*;

fn range_since_ts(range: &str) -> f64 {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    match range {
        "today" => (now - 86_400.0).max(0.0),
        "7d" => (now - 7.0 * 86_400.0).max(0.0),
        "30d" => (now - 30.0 * 86_400.0).max(0.0),
        _ => 0.0,
    }
}

pub fn handle_mcp_request(store: &SeaVoiceStore, req: &Value) -> Value {
    handle_mcp_request_with_providers(store, None, None, req)
}

pub fn handle_mcp_request_with_providers(
    store: &SeaVoiceStore,
    catalog: Option<&engine_providers::CatalogStore>,
    vault_v2: Option<&engine_providers::VaultV2>,
    req: &Value,
) -> Value {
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
                    { "name": "get_transcript", "description": "Get full Markdown transcript with chapters & You/Them turns", "inputSchema": { "type": "object", "required": ["session_id"], "properties": { "session_id": { "type": "integer" } } } },
                    { "name": "list_providers", "description": "List available cloud & voice providers (metadata only, zero secrets)", "inputSchema": { "type": "object", "properties": { "query": { "type": "string" }, "modality": { "type": "string" }, "limit": { "type": "integer" } } } },
                    { "name": "search_models", "description": "Search the embedded models.dev v2 catalog (zero secrets)", "inputSchema": { "type": "object", "properties": { "query": { "type": "string" }, "type": { "type": "string" }, "free": { "type": "boolean" }, "limit": { "type": "integer" } } } },
                    { "name": "get_usage_summary", "description": "Read token/audio/cost summary for SeaVoice cloud usage", "inputSchema": { "type": "object", "properties": { "range": { "type": "string", "enum": ["today", "7d", "30d", "all"] }, "session_id": { "type": "integer" } } } }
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
                "list_providers" => {
                    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                    let mod_f = args
                        .get("modality")
                        .and_then(|v| v.as_str())
                        .and_then(engine_providers::ModelType::from_filter);
                    let lim = args
                        .get("limit")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(50)
                        .min(200) as usize;
                    if let Some(cat) = catalog {
                        let connected: std::collections::HashSet<String> = vault_v2
                            .map(|v| {
                                v.list_accounts(None)
                                    .into_iter()
                                    .map(|a| a.provider_id)
                                    .collect()
                            })
                            .unwrap_or_default();
                        let list: Vec<Value> = cat
                            .list_providers(q, mod_f, false)
                            .into_iter()
                            .filter(|p| {
                                !engine_providers::is_local_provider_id(&p.id) && !p.is_local
                            })
                            .take(lim)
                            .map(|p| {
                                json!({
                                    "id": p.id,
                                    "name": p.name,
                                    "model_count": p.model_count,
                                    "model_types": p.model_types,
                                    "connected": connected.contains(&p.id),
                                    "has_free_models": p.has_free_models,
                                })
                            })
                            .collect();
                        serde_json::to_string_pretty(&list).unwrap_or_default()
                    } else {
                        "{\"error\":\"catalog_unavailable\"}".into()
                    }
                }
                "search_models" => {
                    let q = args.get("query").and_then(|v| v.as_str()).unwrap_or("");
                    let mod_f = args
                        .get("type")
                        .and_then(|v| v.as_str())
                        .and_then(engine_providers::ModelType::from_filter);
                    let free = args.get("free").and_then(|v| v.as_bool()).unwrap_or(false);
                    let lim = args
                        .get("limit")
                        .and_then(|v| v.as_u64())
                        .unwrap_or(25)
                        .min(100) as usize;
                    if let Some(cat) = catalog {
                        let (total, hits) = cat.search_models_filtered(
                            None,
                            q,
                            mod_f,
                            free,
                            false,
                            false,
                            lim,
                            0,
                            &|_, p| !engine_providers::is_local_provider_id(&p.id) && !p.is_local,
                        );
                        let compact: Vec<Value> = hits
                            .into_iter()
                            .map(|m| {
                                json!({
                                    "ref": format!("{}/{}", m.provider_id, m.id),
                                    "name": m.name,
                                    "type": m.model_type,
                                    "context": m.limit.context,
                                    "cost_input": m.cost.input,
                                    "cost_output": m.cost.output,
                                    "status": m.status,
                                })
                            })
                            .collect();
                        serde_json::to_string_pretty(&json!({ "total": total, "models": compact }))
                            .unwrap_or_default()
                    } else {
                        "{\"error\":\"catalog_unavailable\"}".into()
                    }
                }
                "get_usage_summary" => {
                    let range = args
                        .get("range")
                        .and_then(|v| v.as_str())
                        .unwrap_or("today");
                    let sid = args.get("session_id").and_then(|v| v.as_i64());
                    let summary = store
                        .usage_summary(range_since_ts(range), sid)
                        .unwrap_or_default();
                    serde_json::to_string_pretty(&summary).unwrap_or_default()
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
    run_mcp_stdio_with_providers(store, None, None)
}

pub fn run_mcp_stdio_with_providers(
    store: &SeaVoiceStore,
    catalog: Option<&engine_providers::CatalogStore>,
    vault_v2: Option<&engine_providers::VaultV2>,
) -> std::io::Result<()> {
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
            let resp = handle_mcp_request_with_providers(store, catalog, vault_v2, &val);
            writeln!(stdout, "{resp}")?;
            stdout.flush()?;
        }
    }
    Ok(())
}
