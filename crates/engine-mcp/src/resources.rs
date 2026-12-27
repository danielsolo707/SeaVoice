//! Read-only MCP Resources & Resource Templates (`seavoice://...`).

use crate::protocol::{ResourceDefinition, ResourceTemplateDefinition, MAX_TRANSCRIPT_BYTES};
use crate::tools::sanitize_filename;
use crate::McpContext;
use engine_core::redact_secrets;
use engine_local_models::{builtin_downloadable_catalog, LocalModelStore};
use engine_storage::{render_ass_opts, render_markdown_opts, render_srt_opts, render_vtt_opts};
use serde_json::{json, Value};

pub fn resource_definitions() -> Vec<ResourceDefinition> {
    vec![
        ResourceDefinition {
            uri: "seavoice://sessions",
            name: "sessions",
            title: "Recent SeaVoice Sessions",
            description: "JSON summary of the 50 most recent recorded SeaVoice sessions.",
            mime_type: "application/json",
        },
        ResourceDefinition {
            uri: "seavoice://models/local",
            name: "local-models",
            title: "Local Models Inventory",
            description: "Read-only manifest of installed local ASR/LLM models and built-in catalog entries.",
            mime_type: "application/json",
        },
        ResourceDefinition {
            uri: "seavoice://usage/today",
            name: "usage-today",
            title: "Today's Cloud Usage Summary",
            description: "Aggregated token, audio, latency, and estimated USD cost usage over the last 24 hours.",
            mime_type: "application/json",
        },
        ResourceDefinition {
            uri: "seavoice://live/recent",
            name: "live-recent",
            title: "Live Subtitle Snapshot",
            description: "Current live capture status and recent subtitle lines (when connected to the running daemon).",
            mime_type: "application/json",
        },
    ]
}

pub fn resource_template_definitions() -> Vec<ResourceTemplateDefinition> {
    vec![
        ResourceTemplateDefinition {
            uri_template: "seavoice://sessions/{session_id}",
            name: "session-details",
            title: "Session Metadata, Chapters & Speakers",
            description: "Detailed JSON metadata, chapters, and per-session speakers for a session ID.",
            mime_type: "application/json",
        },
        ResourceTemplateDefinition {
            uri_template: "seavoice://sessions/{session_id}/transcript",
            name: "session-transcript",
            title: "Session Markdown Transcript",
            description: "Secret-redacted Markdown transcript for a session (bounded safely to ~60 KiB).",
            mime_type: "text/markdown",
        },
        ResourceTemplateDefinition {
            uri_template: "seavoice://sessions/{session_id}/export/{format}",
            name: "session-export",
            title: "Session Subtitle Export",
            description: "Session subtitle export in srt, vtt, ass, or markdown format.",
            mime_type: "text/plain",
        },
        ResourceTemplateDefinition {
            uri_template: "seavoice://usage/{range}",
            name: "usage-range",
            title: "Cloud Usage Summary by Time Range",
            description: "Cloud usage ledger summary for range in {today, 7d, 30d, all}.",
            mime_type: "application/json",
        },
    ]
}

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

fn make_content(uri: &str, mime_type: &str, text: String) -> Value {
    json!({
        "contents": [{
            "uri": uri,
            "mimeType": mime_type,
            "text": text,
        }]
    })
}

/// Resolve a `seavoice://...` URI into an MCP `resources/read` result.
pub fn read_resource(ctx: &McpContext<'_>, uri: &str) -> Result<Value, String> {
    let trimmed = uri.trim();
    let Some(rest) = trimmed.strip_prefix("seavoice://") else {
        return Err(format!("Unsupported resource URI scheme: {trimmed}"));
    };
    let parts: Vec<&str> = rest.split('/').filter(|p| !p.is_empty()).collect();
    match parts.as_slice() {
        ["sessions"] => {
            let sessions = ctx
                .store
                .and_then(|s| s.list_sessions_paginated(50, 0, None).ok())
                .map(|p| {
                    let items: Vec<Value> = p
                        .items
                        .into_iter()
                        .map(|s| {
                            json!({
                                "id": s.id,
                                "title": if s.title.trim().is_empty() { format!("Session #{}", s.id) } else { redact_secrets(&s.title) },
                                "mode": s.mode,
                                "started": s.started,
                                "ended": s.ended,
                                "entry_count": s.entry_count,
                                "speaker_count": s.speaker_count,
                                "duration_sec": s.duration_sec,
                            })
                        })
                        .collect();
                    json!({ "total": p.total, "sessions": items })
                })
                .unwrap_or_else(|| json!({ "total": 0, "sessions": [] }));
            Ok(make_content(
                trimmed,
                "application/json",
                serde_json::to_string_pretty(&sessions).unwrap_or_default(),
            ))
        }
        ["models", "local"] => {
            let installed: Vec<Value> = ctx
                .models_root
                .and_then(|r| LocalModelStore::new(r).load_manifest().ok())
                .map(|m| {
                    m.models
                        .into_values()
                        .map(|rec| {
                            let filename = sanitize_filename(&rec.file_path);
                            json!({
                                "id": rec.id,
                                "category": rec.category,
                                "runtime": rec.runtime,
                                "quant": rec.quant,
                                "filename": filename,
                                "size_bytes": rec.size_bytes,
                            })
                        })
                        .collect()
                })
                .unwrap_or_default();
            let catalog: Vec<Value> = builtin_downloadable_catalog()
                .into_iter()
                .map(|c| {
                    json!({
                        "id": c.id,
                        "name": c.name,
                        "category": c.category,
                        "runtime": c.runtime,
                        "quant": c.quant,
                        "size_bytes": c.size_bytes,
                    })
                })
                .collect();
            let body = json!({
                "installed": installed,
                "catalog": catalog,
            });
            Ok(make_content(
                trimmed,
                "application/json",
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ))
        }
        ["usage", range] if matches!(*range, "today" | "7d" | "30d" | "all") => {
            let summary = ctx
                .store
                .and_then(|s| s.usage_summary(range_since_ts(range), None).ok())
                .unwrap_or_default();
            let body = json!({ "range": range, "summary": summary });
            Ok(make_content(
                trimmed,
                "application/json",
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ))
        }
        ["live", "recent"] => {
            let body = if let Some(live) = &ctx.live_snapshot {
                let start = live.recent_lines.len().saturating_sub(30);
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
                json!({
                    "mode": "live_daemon",
                    "live_connected": true,
                    "listening": live.listening,
                    "paused": live.paused,
                    "active_session_id": live.active_session_id,
                    "recent_lines": lines,
                })
            } else {
                json!({
                    "mode": "offline_stdio",
                    "live_connected": false,
                    "listening": false,
                    "paused": false,
                    "recent_lines": [],
                })
            };
            Ok(make_content(
                trimmed,
                "application/json",
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ))
        }
        ["sessions", sid_str] => {
            let sid = parse_sid(sid_str)?;
            let store = ctx
                .store
                .ok_or_else(|| format!("Session #{sid} not found (no recordings yet)"))?;
            let summary = store
                .get_session_summary(sid)
                .map_err(|e| format!("Storage error: {e}"))?
                .ok_or_else(|| format!("Session #{sid} not found"))?;
            let chapters = store.get_chapters(sid).unwrap_or_default();
            let speakers = store.list_session_speakers(sid).unwrap_or_default();
            let body = json!({
                "session": {
                    "id": summary.id,
                    "title": if summary.title.trim().is_empty() { format!("Session #{}", summary.id) } else { redact_secrets(&summary.title) },
                    "mode": summary.mode,
                    "started": summary.started,
                    "ended": summary.ended,
                    "entry_count": summary.entry_count,
                    "speaker_count": summary.speaker_count,
                    "duration_sec": summary.duration_sec,
                },
                "chapters": chapters,
                "speakers": speakers,
            });
            Ok(make_content(
                trimmed,
                "application/json",
                serde_json::to_string_pretty(&body).unwrap_or_default(),
            ))
        }
        ["sessions", sid_str, "transcript"] => {
            read_session_export(ctx, trimmed, sid_str, "markdown", "text/markdown")
        }
        ["sessions", sid_str, "export", fmt] => {
            let low = fmt.to_ascii_lowercase();
            let mime = match low.as_str() {
                "markdown" | "md" => "text/markdown",
                "vtt" => "text/vtt",
                "srt" | "ass" => "text/plain",
                _ => {
                    return Err(format!(
                        "Unsupported export format '{fmt}'. Expected srt, vtt, ass, or markdown"
                    ))
                }
            };
            let norm = if low == "md" { "markdown" } else { low.as_str() };
            read_session_export(ctx, trimmed, sid_str, norm, mime)
        }
        _ => Err(format!("Resource not found: {trimmed}")),
    }
}

fn parse_sid(raw: &str) -> Result<i64, String> {
    let sid = raw
        .parse::<i64>()
        .map_err(|_| format!("Invalid session_id '{raw}'"))?;
    if sid < 1 {
        return Err(format!("session_id must be >= 1 (got {sid})"));
    }
    Ok(sid)
}

fn read_session_export(
    ctx: &McpContext<'_>,
    uri: &str,
    sid_str: &str,
    fmt: &str,
    mime: &str,
) -> Result<Value, String> {
    let sid = parse_sid(sid_str)?;
    let store = ctx
        .store
        .ok_or_else(|| format!("Session #{sid} not found (no recordings yet)"))?;
    let summary = store
        .get_session_summary(sid)
        .map_err(|e| format!("Storage error: {e}"))?
        .ok_or_else(|| format!("Session #{sid} not found"))?;
    let title = if summary.title.trim().is_empty() {
        format!("Session #{sid}")
    } else {
        redact_secrets(&summary.title)
    };
    let page = store
        .get_entries_paginated(sid, 0, 200, None, None)
        .map_err(|e| format!("Storage error: {e}"))?;
    let entries: Vec<_> = page
        .items
        .into_iter()
        .map(|mut e| {
            e.original = redact_secrets(&e.original);
            e.translation = redact_secrets(&e.translation);
            e
        })
        .collect();
    let chapters = store.get_chapters(sid).unwrap_or_default();

    let mut rendered = match fmt {
        "srt" => render_srt_opts(&entries, true),
        "vtt" => render_vtt_opts(&entries, true),
        "ass" => render_ass_opts(&title, &entries, true),
        _ => render_markdown_opts(&title, &entries, &chapters, true),
    };
    if rendered.len() > MAX_TRANSCRIPT_BYTES {
        let mut cut = MAX_TRANSCRIPT_BYTES;
        while cut > 0 && !rendered.is_char_boundary(cut) {
            cut -= 1;
        }
        rendered.truncate(cut);
        rendered.push_str("\n\n[Truncated at 60 KiB — use the get_transcript tool with offset/limit for full pagination.]\n");
    } else if page.total > entries.len() {
        rendered.push_str(&format!(
            "\n\n[Showing first {} of {} entries — use the get_transcript tool with offset={} for remaining pages.]\n",
            entries.len(),
            page.total,
            entries.len()
        ));
    }
    Ok(make_content(uri, mime, rendered))
}
