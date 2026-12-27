//! Bounded newline-delimited JSON-RPC 2.0 stdio transport and built-in MCP self-check.

use crate::protocol::{rpc_error, ERR_PARSE, MAX_RPC_LINE_BYTES};
use crate::{McpContext, McpServer, SelfCheckReport};
use serde_json::{json, Value};
use std::io::{self, BufRead, Read, Write};

/// Read one newline-delimited frame from `reader` with a hard byte ceiling (`max_bytes`).
/// Returns `Ok(None)` on clean EOF, `Ok(Some(Ok(line)))` on valid line,
/// or `Ok(Some(Err(oversized_len)))` if the line exceeded `max_bytes` (still drains to `\n` so
/// subsequent frames remain synchronized).
pub fn read_bounded_line<R: BufRead>(
    reader: &mut R,
    max_bytes: usize,
) -> io::Result<Option<Result<String, usize>>> {
    let mut buf = Vec::new();
    let mut limited = reader.take((max_bytes as u64).saturating_add(1));
    let n = limited.read_until(b'\n', &mut buf)?;
    if n == 0 {
        return Ok(None);
    }
    if buf.len() > max_bytes && !buf.ends_with(b"\n") {
        // Drain the rest of the oversized line so framing recovers cleanly.
        let mut total = buf.len();
        let mut discard = Vec::new();
        loop {
            discard.clear();
            let extra = reader.read_until(b'\n', &mut discard)?;
            if extra == 0 {
                break;
            }
            total = total.saturating_add(extra);
            if discard.ends_with(b"\n") {
                break;
            }
        }
        return Ok(Some(Err(total)));
    }
    if buf.len() > max_bytes {
        return Ok(Some(Err(buf.len())));
    }
    match String::from_utf8(buf) {
        Ok(s) => Ok(Some(Ok(s))),
        Err(_) => Ok(Some(Err(0))),
    }
}

/// Run the MCP server over any `BufRead` / `Write` pair (used by both stdio and in-process tests).
/// Guarantees:
/// - Zero non-JSON-RPC writes to `writer` (`stdout` stays 100% protocol-clean)
/// - Hard `MAX_RPC_LINE_BYTES` line cap to prevent OOM
/// - Proper JSON-RPC `-32700` parse errors on malformed frames
/// - Notifications (no `id`) never emit spurious responses
pub fn run_stdio_io<R: BufRead, W: Write>(
    server: &mut McpServer,
    ctx: &McpContext<'_>,
    mut reader: R,
    mut writer: W,
) -> io::Result<()> {
    while let Some(frame) = read_bounded_line(&mut reader, MAX_RPC_LINE_BYTES)? {
        match frame {
            Err(len) => {
                let msg = if len == 0 {
                    "Parse error: request is not valid UTF-8".to_string()
                } else {
                    format!(
                        "Parse error: request exceeds maximum frame size of {MAX_RPC_LINE_BYTES} bytes"
                    )
                };
                let resp = rpc_error(Value::Null, ERR_PARSE, msg, None);
                writeln!(writer, "{resp}")?;
                writer.flush()?;
            }
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let val: Value = match serde_json::from_str(trimmed) {
                    Ok(v) => v,
                    Err(e) => {
                        let resp = rpc_error(
                            Value::Null,
                            ERR_PARSE,
                            format!("Parse error: {e}"),
                            None,
                        );
                        writeln!(writer, "{resp}")?;
                        writer.flush()?;
                        continue;
                    }
                };
                if let Some(resp) = server.handle_request(ctx, &val) {
                    writeln!(writer, "{resp}")?;
                    writer.flush()?;
                }
            }
        }
    }
    Ok(())
}

/// Run the read-only MCP server over process `stdin` / `stdout`.
pub fn run_stdio(ctx: &McpContext<'_>) -> io::Result<()> {
    let mut server = McpServer::new();
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_stdio_io(&mut server, ctx, stdin.lock(), stdout.lock())
}

/// Execute an in-process MCP protocol, schema, and annotation compliance self-check.
pub fn run_self_check(ctx: &McpContext<'_>) -> SelfCheckReport {
    let mut server = McpServer::new();
    let mut checks = Vec::new();
    let mut issues = Vec::new();

    // 1. Handshake
    let init = server.handle_request(
        ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": crate::LATEST_PROTOCOL_VERSION,
                "capabilities": {},
                "clientInfo": { "name": "seavoice-self-check", "version": "1.0" }
            }
        }),
    );
    let init_ok = init
        .as_ref()
        .and_then(|v| v["result"]["protocolVersion"].as_str())
        == Some(crate::LATEST_PROTOCOL_VERSION);
    checks.push(("initialize_handshake".into(), init_ok));
    if !init_ok {
        issues.push("initialize handshake did not negotiate expected protocolVersion".into());
    }

    // 2. Ping
    let ping = server.handle_request(
        ctx,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "ping" }),
    );
    let ping_ok = ping.as_ref().and_then(|v| v.get("result")).is_some();
    checks.push(("ping".into(), ping_ok));
    if !ping_ok {
        issues.push("ping method did not return a valid JSON-RPC result".into());
    }

    // 3. Tools + full 4-hint annotations + outputSchema + additionalProperties: false
    let tools_resp = server
        .handle_request(
            ctx,
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/list" }),
        )
        .unwrap_or(Value::Null);
    let tools = tools_resp["result"]["tools"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut all_annotations_valid = !tools.is_empty();
    let mut all_schemas_valid = !tools.is_empty();
    for t in &tools {
        let name = t["name"].as_str().unwrap_or("<unnamed>");
        let ann = &t["annotations"];
        for hint in [
            "readOnlyHint",
            "destructiveHint",
            "idempotentHint",
            "openWorldHint",
        ] {
            if !ann[hint].is_boolean() {
                all_annotations_valid = false;
                issues.push(format!("tool '{name}' missing boolean annotation '{hint}'"));
            }
        }
        if ann["readOnlyHint"].as_bool() != Some(true)
            || ann["destructiveHint"].as_bool() != Some(false)
        {
            all_annotations_valid = false;
            issues.push(format!(
                "tool '{name}' is expected to declare strict read-only non-destructive hints"
            ));
        }
        if t["inputSchema"]["additionalProperties"].as_bool() != Some(false) {
            all_schemas_valid = false;
            issues.push(format!("tool '{name}' inputSchema must set additionalProperties=false"));
        }
        if t["outputSchema"]["type"].as_str() != Some("object") {
            all_schemas_valid = false;
            issues.push(format!("tool '{name}' missing object outputSchema"));
        }
    }
    checks.push(("tool_annotations_complete".into(), all_annotations_valid));
    checks.push(("tool_schemas_strict".into(), all_schemas_valid));

    // 4. Resources & templates
    let res_resp = server
        .handle_request(
            ctx,
            &json!({ "jsonrpc": "2.0", "id": 4, "method": "resources/list" }),
        )
        .unwrap_or(Value::Null);
    let tpl_resp = server
        .handle_request(
            ctx,
            &json!({ "jsonrpc": "2.0", "id": 5, "method": "resources/templates/list" }),
        )
        .unwrap_or(Value::Null);
    let resource_count = res_resp["result"]["resources"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    let template_count = tpl_resp["result"]["resourceTemplates"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    checks.push(("resources_advertised".into(), resource_count > 0 && template_count > 0));

    // 5. Prompts
    let prm_resp = server
        .handle_request(
            ctx,
            &json!({ "jsonrpc": "2.0", "id": 6, "method": "prompts/list" }),
        )
        .unwrap_or(Value::Null);
    let prompt_count = prm_resp["result"]["prompts"]
        .as_array()
        .map(Vec::len)
        .unwrap_or(0);
    checks.push(("prompts_advertised".into(), prompt_count > 0));

    SelfCheckReport {
        ok: issues.is_empty(),
        protocol_version: crate::LATEST_PROTOCOL_VERSION.into(),
        server_version: env!("CARGO_PKG_VERSION").into(),
        read_only: true,
        tool_count: tools.len(),
        resource_count,
        resource_template_count: template_count,
        prompt_count,
        database_connected: ctx.store.is_some(),
        catalog_loaded: ctx.catalog.is_some(),
        live_attached: ctx.live_snapshot.is_some(),
        checks,
        issues,
    }
}
