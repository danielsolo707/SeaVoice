//! JSON-RPC 2.0 & Model Context Protocol (MCP) wire primitives, protocol negotiation,
//! strict tool annotations, and structured content helpers.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Supported MCP protocol versions ordered newest-first.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &[
    "2025-11-25",
    "2025-06-18",
    "2025-03-26",
    "2024-11-05",
];

/// Default protocol version returned when client requests an unrecognized newer/older revision.
pub const LATEST_PROTOCOL_VERSION: &str = "2025-11-25";

/// Maximum accepted JSON-RPC line/body size in bytes (1 MiB) to guard against OOM payloads.
pub const MAX_RPC_LINE_BYTES: usize = 1024 * 1024;

/// Maximum serialized text payload size per transcript/resource response (~60 KiB) so large
/// multi-hour sessions never overflow stdio buffers or LLM context windows.
pub const MAX_TRANSCRIPT_BYTES: usize = 60 * 1024;

// Standard JSON-RPC 2.0 error codes.
pub const ERR_PARSE: i64 = -32700;
pub const ERR_INVALID_REQUEST: i64 = -32600;
pub const ERR_METHOD_NOT_FOUND: i64 = -32601;
pub const ERR_INVALID_PARAMS: i64 = -32602;
pub const ERR_INTERNAL: i64 = -32603;

/// Negotiate the protocol version requested by the client during `initialize`.
pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    if let Some(req) = requested.map(str::trim) {
        for &ver in SUPPORTED_PROTOCOL_VERSIONS {
            if ver == req {
                return ver;
            }
        }
    }
    LATEST_PROTOCOL_VERSION
}

/// MCP `logging/setLevel` levels ordered from most verbose to least verbose.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum McpLogLevel {
    Debug,
    Info,
    Notice,
    Warning,
    Error,
    Critical,
    Alert,
    Emergency,
}

impl Default for McpLogLevel {
    fn default() -> Self {
        Self::Warning
    }
}

impl McpLogLevel {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "debug" => Some(Self::Debug),
            "info" => Some(Self::Info),
            "notice" => Some(Self::Notice),
            "warning" | "warn" => Some(Self::Warning),
            "error" => Some(Self::Error),
            "critical" => Some(Self::Critical),
            "alert" => Some(Self::Alert),
            "emergency" => Some(Self::Emergency),
            _ => None,
        }
    }
}

/// Mandatory MCP tool annotations with all 4 explicit boolean behavioral hints.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    pub title: String,
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

impl ToolAnnotations {
    /// Strict local read-only annotation set verified against handler behavior.
    pub fn strict_read_only(title: impl Into<String>) -> Self {
        Self {
            title: title.into(),
            read_only_hint: true,
            destructive_hint: false,
            idempotent_hint: true,
            open_world_hint: false,
        }
    }
}

/// Complete MCP tool specification (`tools/list` entry).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub annotations: ToolAnnotations,
    pub input_schema: Value,
    pub output_schema: Value,
}

/// Concrete MCP resource (`resources/list` entry).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceDefinition {
    pub uri: &'static str,
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub mime_type: &'static str,
}

/// Parameterized MCP resource template (`resources/templates/list` entry).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceTemplateDefinition {
    pub uri_template: &'static str,
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub mime_type: &'static str,
}

/// MCP prompt argument definition.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptArgument {
    pub name: &'static str,
    pub description: &'static str,
    pub required: bool,
}

/// MCP prompt definition (`prompts/list` entry).
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PromptDefinition {
    pub name: &'static str,
    pub title: &'static str,
    pub description: &'static str,
    pub arguments: Vec<PromptArgument>,
}

/// Construct a standard JSON-RPC 2.0 success response.
pub fn rpc_result(id: Value, result: Value) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    })
}

/// Construct a standard JSON-RPC 2.0 error response.
pub fn rpc_error(id: Value, code: i64, message: impl Into<String>, data: Option<Value>) -> Value {
    let mut err = json!({
        "code": code,
        "message": message.into(),
    });
    if let Some(d) = data {
        err["data"] = d;
    }
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": err,
    })
}

/// Construct an MCP `tools/call` success payload containing both text content (backward compatible)
/// and `structuredContent` (MCP 2025-06-18+ structured outputs).
pub fn tool_ok(text: String, structured: Value) -> Value {
    json!({
        "content": [{ "type": "text", "text": text }],
        "structuredContent": structured,
        "isError": false,
    })
}

/// Construct an MCP `tools/call` success payload where the text block is pretty-printed JSON of `structured`.
pub fn tool_ok_json(structured: Value) -> Value {
    let text = serde_json::to_string_pretty(&structured).unwrap_or_else(|_| "{}".into());
    tool_ok(text, structured)
}

/// Construct an MCP `tools/call` execution error (`isError: true`) with structured details.
pub fn tool_error(code: &str, message: impl Into<String>) -> Value {
    let msg = message.into();
    json!({
        "content": [{ "type": "text", "text": format!("Error ({code}): {msg}") }],
        "structuredContent": {
            "error": msg,
            "code": code,
        },
        "isError": true,
    })
}

/// Extract an optional `u64` argument with strict type & inclusive bounds checking.
pub fn parse_opt_usize(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    default: usize,
    min: usize,
    max: usize,
) -> Result<usize, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let Some(n) = v.as_u64() else {
                return Err(format!("'{key}' must be a non-negative integer"));
            };
            let n = usize::try_from(n).map_err(|_| format!("'{key}' exceeds platform integer range"))?;
            if n < min || n > max {
                return Err(format!("'{key}' must be between {min} and {max} (got {n})"));
            }
            Ok(n)
        }
    }
}

/// Extract a required positive integer (`>= 1`).
pub fn parse_req_positive_i64(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<i64, String> {
    let Some(v) = obj.get(key) else {
        return Err(format!("Missing required parameter '{key}'"));
    };
    let Some(n) = v.as_i64() else {
        return Err(format!("'{key}' must be an integer"));
    };
    if n < 1 {
        return Err(format!("'{key}' must be >= 1 (got {n})"));
    }
    Ok(n)
}

/// Extract an optional positive integer (`>= 1`).
pub fn parse_opt_positive_i64(
    obj: &serde_json::Map<String, Value>,
    key: &str,
) -> Result<Option<i64>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let Some(n) = v.as_i64() else {
                return Err(format!("'{key}' must be an integer"));
            };
            if n < 1 {
                return Err(format!("'{key}' must be >= 1 (got {n})"));
            }
            Ok(Some(n))
        }
    }
}

/// Extract an optional string with max char length check.
pub fn parse_opt_str<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
    max_chars: usize,
) -> Result<Option<&'a str>, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let Some(s) = v.as_str() else {
                return Err(format!("'{key}' must be a string"));
            };
            if s.chars().count() > max_chars {
                return Err(format!("'{key}' exceeds maximum length of {max_chars} characters"));
            }
            Ok(Some(s))
        }
    }
}

/// Extract a required non-empty string with max char length check.
pub fn parse_req_str<'a>(
    obj: &'a serde_json::Map<String, Value>,
    key: &str,
    max_chars: usize,
) -> Result<&'a str, String> {
    let Some(s) = parse_opt_str(obj, key, max_chars)? else {
        return Err(format!("Missing required parameter '{key}'"));
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Err(format!("'{key}' must not be empty"));
    }
    Ok(trimmed)
}

/// Extract an optional boolean with strict type check.
pub fn parse_opt_bool(
    obj: &serde_json::Map<String, Value>,
    key: &str,
    default: bool,
) -> Result<bool, String> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_bool()
            .ok_or_else(|| format!("'{key}' must be a boolean")),
    }
}

/// Reject unknown parameter keys (matching `additionalProperties: false`).
pub fn reject_unknown_keys(
    obj: &serde_json::Map<String, Value>,
    allowed: &[&str],
) -> Result<(), String> {
    for k in obj.keys() {
        if !allowed.contains(&k.as_str()) {
            return Err(format!("Unknown parameter '{k}'"));
        }
    }
    Ok(())
}
