//! Declarative read-only MCP tool registry and handlers.
//! Every tool is strictly read-only, validates all parameters against its schema,
//! redacts sensitive patterns, bounds output sizes, and emits both text & `structuredContent`.

use crate::protocol::{
    parse_opt_bool, parse_opt_positive_i64, parse_opt_str, parse_opt_usize, parse_req_positive_i64,
    parse_req_str, reject_unknown_keys, tool_error, tool_ok, tool_ok_json, ToolAnnotations,
    ToolDefinition, MAX_TRANSCRIPT_BYTES,
};
use crate::McpContext;
use engine_core::redact_secrets;
use engine_local_models::{builtin_downloadable_catalog, LocalModelStore};
use engine_storage::{
    render_ass_opts, render_markdown_opts, render_srt_opts, render_vtt_opts, MeetingChapter,
    TranscriptEntry,
};
use serde_json::{json, Value};

/// Cross-platform basename extraction splitting on both `/` and `\` so Windows paths
/// stored in `manifest.json` never leak user directories when inspected on Linux/macOS.
pub(crate) fn sanitize_filename(raw: &str) -> String {
    raw.rsplit(['/', '\\'])
        .find(|seg| !seg.trim().is_empty())
        .unwrap_or("model.bin")
        .trim()
        .to_string()
}

const MODALITIES: &[&str] = &[
    "chat",
    "transcription",
    "speech",
    "realtime",
    "embedding",
    "image",
    "video",
    "decision",
];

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

fn sanitize_entry(mut e: TranscriptEntry) -> TranscriptEntry {
    e.original = redact_secrets(&e.original);
    e.translation = redact_secrets(&e.translation);
    e
}

fn sanitize_chapter(mut c: MeetingChapter) -> MeetingChapter {
    c.title = redact_secrets(&c.title);
    c.summary = redact_secrets(&c.summary);
    c
}

/// Complete, deterministic list of all SeaVoice MCP tools.
pub fn tool_definitions() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "list_sessions",
            title: "List SeaVoice Sessions",
            description: "List recorded SeaVoice live translation sessions and meetings with duration, entry counts, speaker counts, and offset pagination.",
            annotations: ToolAnnotations::strict_read_only("List SeaVoice Sessions"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "limit": {
                        "type": "integer",
                        "description": "Maximum number of sessions to return (1-100, default 20).",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 20
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Zero-based pagination offset (default 0).",
                        "minimum": 0,
                        "default": 0
                    },
                    "mode": {
                        "type": "string",
                        "description": "Optional session mode filter (e.g. 'live', 'meetings').",
                        "maxLength": 40
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["total", "offset", "limit", "has_more", "sessions"],
                "properties": {
                    "total": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                    "has_more": { "type": "boolean" },
                    "next_offset": { "type": ["integer", "null"] },
                    "sessions": { "type": "array", "items": { "type": "object" } }
                }
            }),
        },
        ToolDefinition {
            name: "get_session_details",
            title: "Get Session Details",
            description: "Retrieve metadata, chapters, and per-session speaker summaries for a single SeaVoice session (never exposes raw voiceprint vectors).",
            annotations: ToolAnnotations::strict_read_only("Get Session Details"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["session_id"],
                "properties": {
                    "session_id": {
                        "type": "integer",
                        "description": "Numeric SeaVoice session ID (>= 1).",
                        "minimum": 1
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["session", "chapters", "speakers"],
                "properties": {
                    "session": { "type": "object" },
                    "chapters": { "type": "array", "items": { "type": "object" } },
                    "speakers": { "type": "array", "items": { "type": "object" } }
                }
            }),
        },
        ToolDefinition {
            name: "get_transcript",
            title: "Get Session Transcript",
            description: "Fetch a paginated, secret-redacted transcript for a recorded session in markdown, srt, vtt, ass, or json format with optional speaker/language filters.",
            annotations: ToolAnnotations::strict_read_only("Get Session Transcript"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["session_id"],
                "properties": {
                    "session_id": {
                        "type": "integer",
                        "description": "Numeric SeaVoice session ID (>= 1).",
                        "minimum": 1
                    },
                    "format": {
                        "type": "string",
                        "description": "Output format (default 'markdown').",
                        "enum": ["markdown", "srt", "vtt", "ass", "json"],
                        "default": "markdown"
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Zero-based entry offset for paging long transcripts (default 0).",
                        "minimum": 0,
                        "default": 0
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum transcript entries per page (1-200, default 100).",
                        "minimum": 1,
                        "maximum": 200,
                        "default": 100
                    },
                    "speaker_id": {
                        "type": "integer",
                        "description": "Optional per-session speaker ID filter (>= 1).",
                        "minimum": 1
                    },
                    "lang": {
                        "type": "string",
                        "description": "Optional ISO language code filter (e.g. 'en', 'fa', 'ja', 'zh').",
                        "maxLength": 32
                    },
                    "include_speakers": {
                        "type": "boolean",
                        "description": "Include speaker tags in subtitle exports (default true).",
                        "default": true
                    },
                    "include_timestamps": {
                        "type": "boolean",
                        "description": "Include relative [MM:SS] timestamps in Markdown output (default false).",
                        "default": false
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["session_id", "title", "format", "total_entries", "returned_entries", "offset", "truncated", "has_more", "content"],
                "properties": {
                    "session_id": { "type": "integer" },
                    "title": { "type": "string" },
                    "format": { "type": "string" },
                    "total_entries": { "type": "integer" },
                    "returned_entries": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "next_offset": { "type": ["integer", "null"] },
                    "truncated": { "type": "boolean" },
                    "has_more": { "type": "boolean" },
                    "content": { "type": "string" },
                    "entries": { "type": "array", "items": { "type": "object" } }
                }
            }),
        },
        ToolDefinition {
            name: "search_transcripts",
            title: "Search Transcripts (BM25 + CJK + RTL)",
            description: "BM25 and CJK trigram full-text search across original and translated transcripts with Persian/Arabic ZWNJ normalization and optional session/speaker/language filters.",
            annotations: ToolAnnotations::strict_read_only("Search Transcripts"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["query"],
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Search keywords or phrase (1-500 characters).",
                        "minLength": 1,
                        "maxLength": 500
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum matches to return (1-100, default 20).",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 20
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Zero-based pagination offset (default 0).",
                        "minimum": 0,
                        "default": 0
                    },
                    "session_id": {
                        "type": "integer",
                        "description": "Optional session ID filter (>= 1).",
                        "minimum": 1
                    },
                    "speaker_id": {
                        "type": "integer",
                        "description": "Optional per-session speaker ID filter (>= 1).",
                        "minimum": 1
                    },
                    "lang": {
                        "type": "string",
                        "description": "Optional source language code filter (e.g. 'en', 'zh', 'fa').",
                        "maxLength": 32
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["query", "offset", "limit", "returned", "has_more", "hits"],
                "properties": {
                    "query": { "type": "string" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                    "returned": { "type": "integer" },
                    "has_more": { "type": "boolean" },
                    "next_offset": { "type": ["integer", "null"] },
                    "hits": { "type": "array", "items": { "type": "object" } }
                }
            }),
        },
        ToolDefinition {
            name: "get_session_speakers",
            title: "Get Per-Session Speakers",
            description: "List diarized speakers detected inside a SeaVoice session along with utterance counts, total speaking time, color index, and optional pronoun hints (zero voiceprint vectors).",
            annotations: ToolAnnotations::strict_read_only("Get Per-Session Speakers"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "required": ["session_id"],
                "properties": {
                    "session_id": {
                        "type": "integer",
                        "description": "Numeric SeaVoice session ID (>= 1).",
                        "minimum": 1
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["session_id", "count", "speakers"],
                "properties": {
                    "session_id": { "type": "integer" },
                    "count": { "type": "integer" },
                    "speakers": { "type": "array", "items": { "type": "object" } }
                }
            }),
        },
        ToolDefinition {
            name: "list_local_models",
            title: "List Local Models",
            description: "Read-only inventory of locally installed SeaVoice models (manifest metadata with sanitized filenames) and built-in downloadable model catalog entries.",
            annotations: ToolAnnotations::strict_read_only("List Local Models"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "category": {
                        "type": "string",
                        "description": "Optional category filter.",
                        "enum": ["asr", "translation", "tts", "separation"]
                    },
                    "installed_only": {
                        "type": "boolean",
                        "description": "When true, return only installed local models (default false).",
                        "default": false
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["installed_count", "catalog_count", "installed", "catalog"],
                "properties": {
                    "installed_count": { "type": "integer" },
                    "catalog_count": { "type": "integer" },
                    "installed": { "type": "array", "items": { "type": "object" } },
                    "catalog": { "type": "array", "items": { "type": "object" } }
                }
            }),
        },
        ToolDefinition {
            name: "list_providers",
            title: "List Cloud & Voice Providers",
            description: "List cloud and voice providers from the embedded models.dev v2 catalog with public connection metadata only (zero API keys, zero vault decryption).",
            annotations: ToolAnnotations::strict_read_only("List Cloud & Voice Providers"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Optional case-insensitive provider name/ID filter.",
                        "maxLength": 200
                    },
                    "modality": {
                        "type": "string",
                        "description": "Optional model modality filter.",
                        "enum": MODALITIES
                    },
                    "connected_only": {
                        "type": "boolean",
                        "description": "When true, return only providers with a configured local account (default false).",
                        "default": false
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Zero-based pagination offset (default 0).",
                        "minimum": 0,
                        "default": 0
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum providers to return (1-100, default 50).",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 50
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["total", "offset", "limit", "has_more", "providers"],
                "properties": {
                    "total": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                    "has_more": { "type": "boolean" },
                    "next_offset": { "type": ["integer", "null"] },
                    "providers": { "type": "array", "items": { "type": "object" } }
                }
            }),
        },
        ToolDefinition {
            name: "search_models",
            title: "Search Cloud Model Catalog",
            description: "Search the embedded 11,957+ models.dev v2 catalog by keyword, provider, modality, or free tier (metadata & pricing only, zero secrets).",
            annotations: ToolAnnotations::strict_read_only("Search Cloud Model Catalog"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "query": {
                        "type": "string",
                        "description": "Optional keyword query matching model ID or display name.",
                        "maxLength": 200
                    },
                    "provider_id": {
                        "type": "string",
                        "description": "Optional canonical provider ID filter (e.g. 'openai', 'anthropic', 'openrouter').",
                        "maxLength": 120
                    },
                    "type": {
                        "type": "string",
                        "description": "Optional model modality type filter.",
                        "enum": MODALITIES
                    },
                    "free": {
                        "type": "boolean",
                        "description": "When true, return only zero-cost models (default false).",
                        "default": false
                    },
                    "offset": {
                        "type": "integer",
                        "description": "Zero-based pagination offset (default 0).",
                        "minimum": 0,
                        "default": 0
                    },
                    "limit": {
                        "type": "integer",
                        "description": "Maximum models to return (1-100, default 25).",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 25
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["total", "offset", "limit", "has_more", "models"],
                "properties": {
                    "total": { "type": "integer" },
                    "offset": { "type": "integer" },
                    "limit": { "type": "integer" },
                    "has_more": { "type": "boolean" },
                    "next_offset": { "type": ["integer", "null"] },
                    "models": { "type": "array", "items": { "type": "object" } }
                }
            }),
        },
        ToolDefinition {
            name: "get_usage_summary",
            title: "Get Cloud Usage & Cost Summary",
            description: "Read aggregated SeaVoice cloud token, audio duration, latency, and estimated USD spend statistics by time window or session.",
            annotations: ToolAnnotations::strict_read_only("Get Cloud Usage & Cost Summary"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "range": {
                        "type": "string",
                        "description": "Time window for aggregation (default 'today').",
                        "enum": ["today", "7d", "30d", "all"],
                        "default": "today"
                    },
                    "session_id": {
                        "type": "integer",
                        "description": "Optional session ID filter (>= 1).",
                        "minimum": 1
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["range", "summary"],
                "properties": {
                    "range": { "type": "string" },
                    "session_id": { "type": ["integer", "null"] },
                    "summary": { "type": "object" }
                }
            }),
        },
        ToolDefinition {
            name: "get_live_status",
            title: "Get Live Subtitle Status",
            description: "Read current live capture status, language configuration, and recent buffered subtitle lines when attached to a running SeaVoice daemon (returns offline status in standalone stdio mode).",
            annotations: ToolAnnotations::strict_read_only("Get Live Subtitle Status"),
            input_schema: json!({
                "type": "object",
                "additionalProperties": false,
                "properties": {
                    "limit": {
                        "type": "integer",
                        "description": "Maximum recent live subtitle lines to return (1-100, default 20).",
                        "minimum": 1,
                        "maximum": 100,
                        "default": 20
                    }
                }
            }),
            output_schema: json!({
                "type": "object",
                "required": ["mode", "live_connected", "listening", "paused", "privacy_mode", "recent_lines"],
                "properties": {
                    "mode": { "type": "string" },
                    "live_connected": { "type": "boolean" },
                    "listening": { "type": "boolean" },
                    "paused": { "type": "boolean" },
                    "capture_mode": { "type": "string" },
                    "active_session_id": { "type": ["integer", "null"] },
                    "source_lang": { "type": "string" },
                    "target_lang": { "type": "string" },
                    "privacy_mode": { "type": "boolean" },
                    "recent_lines": { "type": "array", "items": { "type": "object" } },
                    "note": { "type": ["string", "null"] }
                }
            }),
        },
    ]
}

/// Returns `true` when `name` matches one of the registered SeaVoice MCP tools.
pub fn is_known_tool(name: &str) -> bool {
    tool_definitions().iter().any(|t| t.name == name)
}

/// Dispatch a validated `tools/call` invocation.
/// Returns `Err(msg)` ONLY for unknown tool names (protocol `-32602`);
/// argument/domain errors return `Ok(tool_error(...))` with `isError: true`.
pub fn call_tool(ctx: &McpContext<'_>, name: &str, raw_args: &Value) -> Result<Value, String> {
    if !is_known_tool(name) {
        return Err(format!("Unknown tool: {name}"));
    }
    let obj = match raw_args {
        Value::Object(m) => m,
        Value::Null => {
            static EMPTY: std::sync::OnceLock<serde_json::Map<String, Value>> =
                std::sync::OnceLock::new();
            EMPTY.get_or_init(serde_json::Map::new)
        }
        _ => {
            return Ok(tool_error(
                "invalid_arguments",
                "Tool arguments must be a JSON object",
            ));
        }
    };

    let result = match name {
        "list_sessions" => handle_list_sessions(ctx, obj),
        "get_session_details" => handle_get_session_details(ctx, obj),
        "get_transcript" => handle_get_transcript(ctx, obj),
        "search_transcripts" => handle_search_transcripts(ctx, obj),
        "get_session_speakers" => handle_get_session_speakers(ctx, obj),
        "list_local_models" => handle_list_local_models(ctx, obj),
        "list_providers" => handle_list_providers(ctx, obj),
        "search_models" => handle_search_models(ctx, obj),
        "get_usage_summary" => handle_get_usage_summary(ctx, obj),
        "get_live_status" => handle_get_live_status(ctx, obj),
        _ => return Err(format!("Unknown tool: {name}")),
    };
    Ok(result)
}

fn handle_list_sessions(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(obj, &["limit", "offset", "mode"]) {
        return tool_error("invalid_arguments", e);
    }
    let limit = match parse_opt_usize(obj, "limit", 20, 1, 100) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let offset = match parse_opt_usize(obj, "offset", 0, 0, 1_000_000) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let mode = match parse_opt_str(obj, "mode", 40) {
        Ok(v) => v.map(str::trim).filter(|s| !s.is_empty()),
        Err(e) => return tool_error("invalid_arguments", e),
    };

    let Some(store) = ctx.store else {
        return tool_ok_json(json!({
            "total": 0,
            "offset": offset,
            "limit": limit,
            "has_more": false,
            "next_offset": Value::Null,
            "sessions": [],
        }));
    };

    match store.list_sessions_paginated(limit, offset, mode) {
        Ok(page) => {
            let sessions: Vec<Value> = page
                .items
                .into_iter()
                .map(|s| {
                    let title = if s.title.trim().is_empty() {
                        format!("Session #{}", s.id)
                    } else {
                        redact_secrets(&s.title)
                    };
                    json!({
                        "id": s.id,
                        "title": title,
                        "mode": s.mode,
                        "started": s.started,
                        "ended": s.ended,
                        "entry_count": s.entry_count,
                        "speaker_count": s.speaker_count,
                        "duration_sec": s.duration_sec,
                    })
                })
                .collect();
            let has_more = offset.saturating_add(sessions.len()) < page.total;
            let next_offset = has_more.then_some(offset.saturating_add(sessions.len()));
            tool_ok_json(json!({
                "total": page.total,
                "offset": offset,
                "limit": limit,
                "has_more": has_more,
                "next_offset": next_offset,
                "sessions": sessions,
            }))
        }
        Err(e) => tool_error("storage_error", format!("Failed to list sessions: {e}")),
    }
}

fn handle_get_session_details(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(obj, &["session_id"]) {
        return tool_error("invalid_arguments", e);
    }
    let sid = match parse_req_positive_i64(obj, "session_id") {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let Some(store) = ctx.store else {
        return tool_error("not_found", format!("Session #{sid} not found (no recordings yet)"));
    };
    let summary = match store.get_session_summary(sid) {
        Ok(Some(s)) => s,
        Ok(None) => return tool_error("not_found", format!("Session #{sid} not found")),
        Err(e) => return tool_error("storage_error", format!("Failed to load session #{sid}: {e}")),
    };
    let chapters: Vec<MeetingChapter> = match store.get_chapters(sid) {
        Ok(ch) => ch.into_iter().map(sanitize_chapter).collect(),
        Err(e) => return tool_error("storage_error", format!("Failed to load chapters: {e}")),
    };
    let speakers = match store.list_session_speakers(sid) {
        Ok(sp) => sp,
        Err(e) => return tool_error("storage_error", format!("Failed to load speakers: {e}")),
    };
    let title = if summary.title.trim().is_empty() {
        format!("Session #{}", summary.id)
    } else {
        redact_secrets(&summary.title)
    };
    tool_ok_json(json!({
        "session": {
            "id": summary.id,
            "title": title,
            "mode": summary.mode,
            "started": summary.started,
            "ended": summary.ended,
            "entry_count": summary.entry_count,
            "speaker_count": summary.speaker_count,
            "duration_sec": summary.duration_sec,
        },
        "chapters": chapters,
        "speakers": speakers,
    }))
}

fn handle_get_transcript(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(
        obj,
        &[
            "session_id",
            "format",
            "offset",
            "limit",
            "speaker_id",
            "lang",
            "include_speakers",
            "include_timestamps",
        ],
    ) {
        return tool_error("invalid_arguments", e);
    }
    let sid = match parse_req_positive_i64(obj, "session_id") {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let fmt = match parse_opt_str(obj, "format", 16) {
        Ok(Some(raw)) => {
            let low = raw.trim().to_ascii_lowercase();
            if matches!(low.as_str(), "markdown" | "srt" | "vtt" | "ass" | "json") {
                low
            } else {
                return tool_error(
                    "invalid_arguments",
                    format!("Unsupported format '{raw}'. Expected one of: markdown, srt, vtt, ass, json"),
                );
            }
        }
        Ok(None) => "markdown".to_string(),
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let offset = match parse_opt_usize(obj, "offset", 0, 0, 10_000_000) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let limit = match parse_opt_usize(obj, "limit", 100, 1, 200) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let speaker_id = match parse_opt_positive_i64(obj, "speaker_id") {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let lang = match parse_opt_str(obj, "lang", 32) {
        Ok(v) => v.map(str::trim).filter(|s| !s.is_empty()),
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let include_speakers = match parse_opt_bool(obj, "include_speakers", true) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let include_timestamps = match parse_opt_bool(obj, "include_timestamps", false) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };

    let Some(store) = ctx.store else {
        return tool_error("not_found", format!("Session #{sid} not found (no recordings yet)"));
    };
    let summary = match store.get_session_summary(sid) {
        Ok(Some(s)) => s,
        Ok(None) => return tool_error("not_found", format!("Session #{sid} not found")),
        Err(e) => return tool_error("storage_error", format!("Failed to load session #{sid}: {e}")),
    };
    let title = if summary.title.trim().is_empty() {
        format!("Session #{sid}")
    } else {
        redact_secrets(&summary.title)
    };
    let page = match store.get_entries_paginated(sid, offset, limit, speaker_id, lang) {
        Ok(p) => p,
        Err(e) => return tool_error("storage_error", format!("Failed to load entries: {e}")),
    };
    let chapters: Vec<MeetingChapter> = if offset == 0 && fmt == "markdown" {
        store
            .get_chapters(sid)
            .unwrap_or_default()
            .into_iter()
            .map(sanitize_chapter)
            .collect()
    } else {
        Vec::new()
    };

    // Enforce bounded response byte size (~60 KiB) by slicing entries gracefully rather than
    // truncating mid-UTF8/mid-JSON.
    let all_sanitized: Vec<TranscriptEntry> = page.items.into_iter().map(sanitize_entry).collect();
    let (selected, truncated) =
        fit_entries_to_budget(&title, &fmt, &all_sanitized, &chapters, include_speakers, include_timestamps);
    let returned = selected.len();
    let has_more = offset.saturating_add(returned) < page.total;
    let next_offset = has_more.then_some(offset.saturating_add(returned));

    let rendered = render_format(
        &title,
        &fmt,
        &selected,
        &chapters,
        include_speakers,
        include_timestamps,
    );

    let structured = json!({
        "session_id": sid,
        "title": title,
        "format": fmt,
        "total_entries": page.total,
        "returned_entries": returned,
        "offset": offset,
        "next_offset": next_offset,
        "truncated": truncated,
        "has_more": has_more,
        "content": rendered,
        "entries": if fmt == "json" { json!(selected) } else { json!([]) },
    });

    let text = if fmt == "json" {
        serde_json::to_string_pretty(&structured).unwrap_or_default()
    } else {
        let mut t = rendered;
        if has_more {
            let nxt = next_offset.unwrap_or(offset + returned);
            t.push_str(&format!(
                "\n<!-- Paginated: returned {returned}/{} entries starting at offset {offset}. Call get_transcript with offset={nxt} for more. -->\n",
                page.total
            ));
        }
        t
    };

    tool_ok(text, structured)
}

fn render_format(
    title: &str,
    fmt: &str,
    entries: &[TranscriptEntry],
    chapters: &[MeetingChapter],
    include_speakers: bool,
    include_timestamps: bool,
) -> String {
    match fmt {
        "srt" => render_srt_opts(entries, include_speakers),
        "vtt" => render_vtt_opts(entries, include_speakers),
        "ass" => render_ass_opts(title, entries, include_speakers),
        "json" => serde_json::to_string_pretty(entries).unwrap_or_else(|_| "[]".into()),
        _ => render_markdown_opts(title, entries, chapters, include_timestamps),
    }
}

fn fit_entries_to_budget(
    title: &str,
    fmt: &str,
    entries: &[TranscriptEntry],
    chapters: &[MeetingChapter],
    include_speakers: bool,
    include_timestamps: bool,
) -> (Vec<TranscriptEntry>, bool) {
    if entries.is_empty() {
        return (Vec::new(), false);
    }
    let full = render_format(title, fmt, entries, chapters, include_speakers, include_timestamps);
    if full.len() <= MAX_TRANSCRIPT_BYTES {
        return (entries.to_vec(), false);
    }
    // Binary search for the largest prefix whose rendered size fits within MAX_TRANSCRIPT_BYTES.
    let mut lo = 1usize;
    let mut hi = entries.len();
    let mut best = 1usize;
    while lo <= hi {
        let mid = lo + (hi - lo) / 2;
        let sample = render_format(
            title,
            fmt,
            &entries[..mid],
            chapters,
            include_speakers,
            include_timestamps,
        );
        if sample.len() <= MAX_TRANSCRIPT_BYTES {
            best = mid;
            lo = mid + 1;
        } else {
            if mid == 1 {
                best = 1;
                break;
            }
            hi = mid - 1;
        }
    }
    (entries[..best].to_vec(), true)
}

fn handle_search_transcripts(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(
        obj,
        &["query", "limit", "offset", "session_id", "speaker_id", "lang"],
    ) {
        return tool_error("invalid_arguments", e);
    }
    let query = match parse_req_str(obj, "query", 500) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let limit = match parse_opt_usize(obj, "limit", 20, 1, 100) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let offset = match parse_opt_usize(obj, "offset", 0, 0, 100_000) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let session_id = match parse_opt_positive_i64(obj, "session_id") {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let speaker_id = match parse_opt_positive_i64(obj, "speaker_id") {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let lang = match parse_opt_str(obj, "lang", 32) {
        Ok(v) => v.map(str::trim).filter(|s| !s.is_empty()),
        Err(e) => return tool_error("invalid_arguments", e),
    };

    let Some(store) = ctx.store else {
        return tool_ok_json(json!({
            "query": query,
            "offset": offset,
            "limit": limit,
            "returned": 0,
            "has_more": false,
            "next_offset": Value::Null,
            "hits": [],
        }));
    };

    match store.search_bm25_filtered(query, limit, offset, session_id, speaker_id, lang) {
        Ok(res) => {
            let hits: Vec<Value> = res
                .hits
                .into_iter()
                .map(|mut h| {
                    h.entry = sanitize_entry(h.entry);
                    json!({
                        "rank": h.rank,
                        "entry": h.entry,
                    })
                })
                .collect();
            let next_offset = res
                .has_more
                .then_some(offset.saturating_add(res.total_returned));
            tool_ok_json(json!({
                "query": query,
                "offset": offset,
                "limit": limit,
                "returned": res.total_returned,
                "has_more": res.has_more,
                "next_offset": next_offset,
                "hits": hits,
            }))
        }
        Err(e) => tool_error("storage_error", format!("Full-text search failed: {e}")),
    }
}

fn handle_get_session_speakers(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(obj, &["session_id"]) {
        return tool_error("invalid_arguments", e);
    }
    let sid = match parse_req_positive_i64(obj, "session_id") {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let Some(store) = ctx.store else {
        return tool_error("not_found", format!("Session #{sid} not found (no recordings yet)"));
    };
    match store.get_session_summary(sid) {
        Ok(Some(_)) => {}
        Ok(None) => return tool_error("not_found", format!("Session #{sid} not found")),
        Err(e) => return tool_error("storage_error", format!("Failed to check session: {e}")),
    }
    match store.list_session_speakers(sid) {
        Ok(speakers) => tool_ok_json(json!({
            "session_id": sid,
            "count": speakers.len(),
            "speakers": speakers,
        })),
        Err(e) => tool_error("storage_error", format!("Failed to list speakers: {e}")),
    }
}

fn handle_list_local_models(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(obj, &["category", "installed_only"]) {
        return tool_error("invalid_arguments", e);
    }
    let category = match parse_opt_str(obj, "category", 32) {
        Ok(Some(raw)) => {
            let low = raw.trim().to_ascii_lowercase();
            if matches!(low.as_str(), "asr" | "translation" | "tts" | "separation") {
                Some(low)
            } else {
                return tool_error(
                    "invalid_arguments",
                    format!("Unsupported category '{raw}'. Expected one of: asr, translation, tts, separation"),
                );
            }
        }
        Ok(None) => None,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let installed_only = match parse_opt_bool(obj, "installed_only", false) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };

    let installed: Vec<Value> = ctx
        .models_root
        .and_then(|root| LocalModelStore::new(root).load_manifest().ok())
        .map(|manifest| {
            manifest
                .models
                .into_values()
                .filter(|m| {
                    category
                        .as_deref()
                        .is_none_or(|c| m.category.eq_ignore_ascii_case(c))
                })
                .map(|m| {
                    // Expose only the basename across both `/` and `\` — never leak OS user-directory paths.
                    let filename = sanitize_filename(&m.file_path);
                    json!({
                        "id": m.id,
                        "category": m.category,
                        "runtime": m.runtime,
                        "quant": m.quant,
                        "filename": filename,
                        "size_bytes": m.size_bytes,
                        "verified_sha256": !m.sha256.trim().is_empty(),
                    })
                })
                .collect()
        })
        .unwrap_or_default();

    let catalog: Vec<Value> = if installed_only {
        Vec::new()
    } else {
        builtin_downloadable_catalog()
            .into_iter()
            .filter(|m| {
                category
                    .as_deref()
                    .is_none_or(|c| m.category.eq_ignore_ascii_case(c))
            })
            .map(|m| {
                json!({
                    "id": m.id,
                    "name": m.name,
                    "category": m.category,
                    "runtime": m.runtime,
                    "quant": m.quant,
                    "size_bytes": m.size_bytes,
                    "has_sha256": m.sha256.is_some(),
                })
            })
            .collect()
    };

    tool_ok_json(json!({
        "installed_count": installed.len(),
        "catalog_count": catalog.len(),
        "installed": installed,
        "catalog": catalog,
    }))
}

fn handle_list_providers(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) =
        reject_unknown_keys(obj, &["query", "modality", "connected_only", "offset", "limit"])
    {
        return tool_error("invalid_arguments", e);
    }
    let q = match parse_opt_str(obj, "query", 200) {
        Ok(v) => v.unwrap_or(""),
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let mod_f = match parse_opt_str(obj, "modality", 32) {
        Ok(Some(raw)) => match engine_providers::ModelType::from_filter(raw) {
            Some(mt) => Some(mt),
            None => {
                return tool_error(
                    "invalid_arguments",
                    format!("Unknown modality '{raw}'. Expected one of: {}", MODALITIES.join(", ")),
                )
            }
        },
        Ok(None) => None,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let connected_only = match parse_opt_bool(obj, "connected_only", false) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let offset = match parse_opt_usize(obj, "offset", 0, 0, 100_000) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let limit = match parse_opt_usize(obj, "limit", 50, 1, 100) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };

    let Some(cat) = ctx.catalog else {
        return tool_error("catalog_unavailable", "Provider catalog is not loaded");
    };

    let filtered: Vec<_> = cat
        .list_providers(q, mod_f, false)
        .into_iter()
        .filter(|p| !engine_providers::is_local_provider_id(&p.id) && !p.is_local)
        .filter(|p| {
            !connected_only
                || ctx
                    .connected_providers
                    .contains(&engine_providers::canonical_provider_alias(&p.id))
        })
        .collect();
    let total = filtered.len();
    let page: Vec<Value> = filtered
        .into_iter()
        .skip(offset)
        .take(limit)
        .map(|p| {
            let canon = engine_providers::canonical_provider_alias(&p.id);
            json!({
                "id": p.id,
                "name": p.name,
                "model_count": p.model_count,
                "model_types": p.model_types,
                "connected": ctx.connected_providers.contains(&canon),
                "has_free_models": p.has_free_models,
            })
        })
        .collect();
    let has_more = offset.saturating_add(page.len()) < total;
    let next_offset = has_more.then_some(offset.saturating_add(page.len()));
    tool_ok_json(json!({
        "total": total,
        "offset": offset,
        "limit": limit,
        "has_more": has_more,
        "next_offset": next_offset,
        "providers": page,
    }))
}

fn handle_search_models(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(
        obj,
        &["query", "provider_id", "type", "free", "offset", "limit"],
    ) {
        return tool_error("invalid_arguments", e);
    }
    let q = match parse_opt_str(obj, "query", 200) {
        Ok(v) => v.unwrap_or(""),
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let provider_id = match parse_opt_str(obj, "provider_id", 120) {
        Ok(v) => v.map(str::trim).filter(|s| !s.is_empty()),
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let mod_f = match parse_opt_str(obj, "type", 32) {
        Ok(Some(raw)) => match engine_providers::ModelType::from_filter(raw) {
            Some(mt) => Some(mt),
            None => {
                return tool_error(
                    "invalid_arguments",
                    format!("Unknown model type '{raw}'. Expected one of: {}", MODALITIES.join(", ")),
                )
            }
        },
        Ok(None) => None,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let free = match parse_opt_bool(obj, "free", false) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let offset = match parse_opt_usize(obj, "offset", 0, 0, 100_000) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let limit = match parse_opt_usize(obj, "limit", 25, 1, 100) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };

    let Some(cat) = ctx.catalog else {
        return tool_error("catalog_unavailable", "Model catalog is not loaded");
    };

    let (total, hits) = cat.search_models_filtered(
        provider_id,
        q,
        mod_f,
        free,
        false,
        false,
        limit,
        offset,
        &|_, p| !engine_providers::is_local_provider_id(&p.id) && !p.is_local,
    );
    let models: Vec<Value> = hits
        .into_iter()
        .map(|m| {
            json!({
                "ref": format!("{}/{}", m.provider_id, m.id),
                "provider_id": m.provider_id,
                "id": m.id,
                "name": m.name,
                "type": m.model_type,
                "context": m.limit.context,
                "cost_input": m.cost.input,
                "cost_output": m.cost.output,
                "status": m.status,
            })
        })
        .collect();
    let has_more = offset.saturating_add(models.len()) < total;
    let next_offset = has_more.then_some(offset.saturating_add(models.len()));
    tool_ok_json(json!({
        "total": total,
        "offset": offset,
        "limit": limit,
        "has_more": has_more,
        "next_offset": next_offset,
        "models": models,
    }))
}

fn handle_get_usage_summary(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(obj, &["range", "session_id"]) {
        return tool_error("invalid_arguments", e);
    }
    let range = match parse_opt_str(obj, "range", 16) {
        Ok(Some(raw)) => {
            let low = raw.trim().to_ascii_lowercase();
            if matches!(low.as_str(), "today" | "7d" | "30d" | "all") {
                low
            } else {
                return tool_error(
                    "invalid_arguments",
                    format!("Invalid range '{raw}'. Expected one of: today, 7d, 30d, all"),
                );
            }
        }
        Ok(None) => "today".to_string(),
        Err(e) => return tool_error("invalid_arguments", e),
    };
    let session_id = match parse_opt_positive_i64(obj, "session_id") {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };

    let summary = match ctx.store {
        Some(store) => match store.usage_summary(range_since_ts(&range), session_id) {
            Ok(s) => s,
            Err(e) => return tool_error("storage_error", format!("Failed to read usage summary: {e}")),
        },
        None => engine_storage::UsageSummary::default(),
    };

    tool_ok_json(json!({
        "range": range,
        "session_id": session_id,
        "summary": summary,
    }))
}

fn handle_get_live_status(ctx: &McpContext<'_>, obj: &serde_json::Map<String, Value>) -> Value {
    if let Err(e) = reject_unknown_keys(obj, &["limit"]) {
        return tool_error("invalid_arguments", e);
    }
    let limit = match parse_opt_usize(obj, "limit", 20, 1, 100) {
        Ok(v) => v,
        Err(e) => return tool_error("invalid_arguments", e),
    };
    if let Some(live) = &ctx.live_snapshot {
        let start = live.recent_lines.len().saturating_sub(limit);
        let lines: Vec<Value> = live.recent_lines[start..]
            .iter()
            .map(|ln| {
                json!({
                    "id": ln.id,
                    "speaker": ln.speaker,
                    "lang": ln.lang,
                    "original": redact_secrets(&ln.original),
                    "translation": redact_secrets(&ln.translation),
                    "partial": ln.partial,
                })
            })
            .collect();
        tool_ok_json(json!({
            "mode": "live_daemon",
            "live_connected": true,
            "listening": live.listening,
            "paused": live.paused,
            "capture_mode": live.capture_mode,
            "active_session_id": live.active_session_id,
            "source_lang": live.source_lang,
            "target_lang": live.target_lang,
            "privacy_mode": ctx.privacy_mode,
            "recent_lines": lines,
            "note": Value::Null,
        }))
    } else {
        tool_ok_json(json!({
            "mode": "offline_stdio",
            "live_connected": false,
            "listening": false,
            "paused": false,
            "capture_mode": "offline",
            "active_session_id": Value::Null,
            "source_lang": "",
            "target_lang": "",
            "privacy_mode": ctx.privacy_mode,
            "recent_lines": [],
            "note": "Running in standalone offline stdio mode. Enable Local Streamable HTTP MCP (/mcp) in SeaVoice Settings to query real-time live capture state.",
        }))
    }
}
