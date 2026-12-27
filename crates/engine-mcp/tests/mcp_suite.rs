//! Comprehensive MCP compliance, annotation honesty, security, scalability, and transport test suite.
//! Guarantees 100% coverage across all 10 tools, all 8 resources/templates, and all 5 prompts.

use engine_local_models::{InstalledModelRecord, LocalModelStore};
use engine_mcp::{
    handle_single_request, read_privacy_mode_readonly, run_self_check, run_stdio_io,
    LiveLineSnapshot, LiveSnapshot, McpContext, McpServer, ERR_INVALID_PARAMS, ERR_INVALID_REQUEST,
    ERR_METHOD_NOT_FOUND, ERR_PARSE, LATEST_PROTOCOL_VERSION, MAX_RPC_LINE_BYTES,
    MAX_TRANSCRIPT_BYTES, SUPPORTED_PROTOCOL_VERSIONS,
};
use engine_providers::{read_connected_provider_ids_readonly, CatalogStore};
use engine_storage::{SeaVoiceStore, UsageEventRow};
use serde_json::{json, Value};
use std::collections::HashSet;
use std::io::Cursor;

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "seavoice_mcp_test_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&p);
    std::fs::create_dir_all(&p).unwrap();
    p
}

fn seed_rich_store(store: &SeaVoiceStore) -> (i64, i64) {
    let s1 = store
        .new_session("Architecture Kickoff", "meetings", 1000.0)
        .unwrap();
    store
        .upsert_session_speaker(s1, 1, 4.5, 1001.0)
        .unwrap();
    store
        .upsert_session_speaker(s1, 2, 3.0, 1005.0)
        .unwrap();
    store
        .update_session_speaker(s1, 2, Some("female"), Some(2))
        .unwrap();
    store
        .save_speaker_prototype(s1, 1, &[0.1, 0.2, 0.3, 0.4], 4.5, 0.9, 1001.0, 4)
        .unwrap();
    store
        .add_chapter(
            s1,
            1000.0,
            "MCP Security Review",
            "Verified read-only annotations and secret redaction",
        )
        .unwrap();
    store
        .add_entry_with_speaker_id(
            s1,
            1001.0,
            2.5,
            "spk:1",
            Some(1),
            "en",
            "Let us audit the MCP server and never leak sk-proj-SECRETVALUE1234567890123456",
            "بیایید سرور MCP را ممیزی کنیم و کلید را لو ندهیم",
        )
        .unwrap();
    store
        .add_entry_with_speaker_id(
            s1,
            1005.0,
            3.0,
            "spk:2",
            Some(2),
            "zh",
            "我们正在测试中文字幕实时搜索功能",
            "من نمی‌خواهم كیفیت صدا خراب شود",
        )
        .unwrap();
    store.end_session(s1, 1020.0).unwrap();

    let s2 = store.new_session("Anime Night", "live", 2000.0).unwrap();
    store
        .add_entry(s2, 2001.0, 2.0, "them", "ja", "おはようございます", "صبح بخیر")
        .unwrap();
    store.end_session(s2, 2010.0).unwrap();

    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs_f64();
    store
        .add_usage_event(&UsageEventRow {
            id: 0,
            session_id: Some(s1),
            ts: now - 30.0,
            task: "live".into(),
            provider_id: "openrouter".into(),
            account_id: Some("acc_1".into()),
            model_id: "openai/gpt-4o-mini".into(),
            variant: None,
            input_tokens: 500,
            output_tokens: 200,
            reasoning_tokens: 0,
            cache_read_tokens: 50,
            cache_write_tokens: 0,
            audio_seconds: 12.5,
            cost_usd: 0.0042,
            latency_ms: 320,
            ttft_ms: 110,
            status: "ok".into(),
            error_kind: None,
        })
        .unwrap();

    (s1, s2)
}

#[test]
fn mcp_annotation_honesty_and_schema_audit() {
    // Structural least-privilege check on Cargo.toml: engine-mcp must never depend on HTTP/network/Win32 crates.
    let cargo_toml = include_str!("../Cargo.toml");
    for forbidden in ["reqwest", "axum", "tokio", "engine-native-win", "windows-sys", "cpal"] {
        assert!(
            !cargo_toml.contains(forbidden),
            "engine-mcp must stay zero-network/zero-Win32; found forbidden dependency '{forbidden}'"
        );
    }

    let empty = HashSet::new();
    let ctx = McpContext {
        store: None,
        catalog: None,
        connected_providers: &empty,
        models_root: None,
        live_snapshot: None,
        privacy_mode: false,
    };
    let report = run_self_check(&ctx);
    assert!(report.ok, "self-check failed: {:?}", report.issues);
    assert_eq!(report.tool_count, 10);
    assert_eq!(report.resource_count, 4);
    assert_eq!(report.resource_template_count, 4);
    assert_eq!(report.prompt_count, 5);

    let list = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/list" }),
    );
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 10);
    for t in tools {
        let name = t["name"].as_str().unwrap();
        assert!(!t["title"].as_str().unwrap_or("").is_empty(), "missing title on {name}");
        assert!(
            !t["description"].as_str().unwrap_or("").is_empty(),
            "missing description on {name}"
        );
        let ann = &t["annotations"];
        assert_eq!(ann["readOnlyHint"].as_bool(), Some(true), "readOnlyHint on {name}");
        assert_eq!(ann["destructiveHint"].as_bool(), Some(false), "destructiveHint on {name}");
        assert_eq!(ann["idempotentHint"].as_bool(), Some(true), "idempotentHint on {name}");
        assert_eq!(ann["openWorldHint"].as_bool(), Some(false), "openWorldHint on {name}");
        assert_eq!(
            t["inputSchema"]["additionalProperties"].as_bool(),
            Some(false),
            "additionalProperties=false required on {name}"
        );
        assert_eq!(
            t["outputSchema"]["type"].as_str(),
            Some("object"),
            "outputSchema object required on {name}"
        );
    }
}

#[test]
fn protocol_handshake_negotiation_ping_notifications_and_discover() {
    let empty = HashSet::new();
    let ctx = McpContext {
        store: None,
        catalog: None,
        connected_providers: &empty,
        models_root: None,
        live_snapshot: None,
        privacy_mode: false,
    };

    for &ver in SUPPORTED_PROTOCOL_VERSIONS {
        let mut srv = McpServer::new();
        let resp = srv
            .handle_request(
                &ctx,
                &json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": { "protocolVersion": ver }
                }),
            )
            .unwrap();
        assert_eq!(resp["result"]["protocolVersion"].as_str(), Some(ver));
        assert!(resp["result"]["instructions"].as_str().unwrap().contains("read-only"));
        assert!(resp["result"]["capabilities"]["tools"].is_object());
        assert!(resp["result"]["capabilities"]["resources"].is_object());
        assert!(resp["result"]["capabilities"]["prompts"].is_object());
    }

    // Unrecognized client version negotiates to latest supported version.
    let mut srv = McpServer::new();
    let fallback = srv
        .handle_request(
            &ctx,
            &json!({
                "jsonrpc": "2.0",
                "id": 10,
                "method": "initialize",
                "params": { "protocolVersion": "2099-01-01" }
            }),
        )
        .unwrap();
    assert_eq!(
        fallback["result"]["protocolVersion"].as_str(),
        Some(LATEST_PROTOCOL_VERSION)
    );

    // Notifications produce NO JSON-RPC response.
    assert!(srv
        .handle_request(
            &ctx,
            &json!({ "jsonrpc": "2.0", "method": "notifications/initialized" })
        )
        .is_none());

    // ping + logging/setLevel + server/discover
    let ping = srv
        .handle_request(&ctx, &json!({ "jsonrpc": "2.0", "id": 11, "method": "ping" }))
        .unwrap();
    assert!(ping["result"].is_object());

    let log_ok = srv
        .handle_request(
            &ctx,
            &json!({ "jsonrpc": "2.0", "id": 12, "method": "logging/setLevel", "params": { "level": "info" } }),
        )
        .unwrap();
    assert!(log_ok["result"].is_object());

    let log_bad = srv
        .handle_request(
            &ctx,
            &json!({ "jsonrpc": "2.0", "id": 13, "method": "logging/setLevel", "params": { "level": "noisy" } }),
        )
        .unwrap();
    assert_eq!(log_bad["error"]["code"].as_i64(), Some(ERR_INVALID_PARAMS));

    let disc = srv
        .handle_request(
            &ctx,
            &json!({ "jsonrpc": "2.0", "id": 14, "method": "server/discover" }),
        )
        .unwrap();
    assert_eq!(disc["result"]["tools"].as_array().unwrap().len(), 10);
    assert_eq!(disc["result"]["prompts"].as_array().unwrap().len(), 5);
}

#[test]
fn all_ten_tools_covered_with_structured_outputs_and_filters() {
    let dir = temp_dir("all_tools");
    let store = SeaVoiceStore::open_in_memory().unwrap();
    let (s1, s2) = seed_rich_store(&store);
    let catalog = CatalogStore::open(&dir, None);

    // Seed local model manifest
    let models_dir = dir.join("models");
    let lms = LocalModelStore::new(&models_dir);
    lms.record_installed(InstalledModelRecord {
        id: "hy-mt3-1.8b".into(),
        category: "translation".into(),
        runtime: "llama-server".into(),
        quant: "Q4_K_M".into(),
        file_path: r"C:\Users\SecretUser\AppData\Local\SeaVoice\models\Hy-MT3-1.8B-Q4_K_M.gguf".into(),
        sha256: "abc123".into(),
        size_bytes: 1_348_432_160,
    })
    .unwrap();

    let mut connected = HashSet::new();
    connected.insert("anthropic".to_string());

    let ctx = McpContext {
        store: Some(&store),
        catalog: Some(&catalog),
        connected_providers: &connected,
        models_root: Some(models_dir.as_path()),
        live_snapshot: Some(LiveSnapshot {
            listening: true,
            paused: false,
            capture_mode: "loopback".into(),
            active_session_id: Some(s2),
            source_lang: "ja".into(),
            target_lang: "fa".into(),
            recent_lines: vec![LiveLineSnapshot {
                id: 7,
                speaker: "spk:1".into(),
                original: "Live key sk-proj-SHOULDNEVERLEAK9999999999999".into(),
                translation: "کلید زنده".into(),
                lang: "en".into(),
                partial: false,
            }],
        }),
        privacy_mode: false,
    };

    let call = |name: &str, args: Value| -> Value {
        let resp = handle_single_request(
            &ctx,
            &json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": args }
            }),
        );
        assert!(resp.get("error").is_none(), "unexpected RPC error for {name}: {resp}");
        assert_eq!(resp["result"]["isError"].as_bool(), Some(false), "tool {name} errored: {resp}");
        resp["result"].clone()
    };

    // 1. list_sessions
    let r1 = call("list_sessions", json!({ "limit": 1, "offset": 0 }));
    assert_eq!(r1["structuredContent"]["total"].as_u64(), Some(2));
    assert_eq!(r1["structuredContent"]["has_more"].as_bool(), Some(true));
    assert_eq!(r1["structuredContent"]["next_offset"].as_u64(), Some(1));
    let r1_mode = call("list_sessions", json!({ "mode": "meetings" }));
    assert_eq!(r1_mode["structuredContent"]["total"].as_u64(), Some(1));

    // 2. get_session_details
    let r2 = call("get_session_details", json!({ "session_id": s1 }));
    assert_eq!(r2["structuredContent"]["session"]["title"].as_str(), Some("Architecture Kickoff"));
    assert_eq!(r2["structuredContent"]["chapters"].as_array().unwrap().len(), 1);
    assert_eq!(r2["structuredContent"]["speakers"].as_array().unwrap().len(), 2);

    // 3. get_transcript (all formats + secret redaction + speaker filter + timestamps)
    let r3_md = call(
        "get_transcript",
        json!({ "session_id": s1, "format": "markdown", "include_timestamps": true }),
    );
    let md_text = r3_md["content"][0]["text"].as_str().unwrap();
    assert!(md_text.contains("# Architecture Kickoff"));
    assert!(md_text.contains("[00:00]"));
    assert!(
        !md_text.contains("SECRETVALUE1234567890123456"),
        "API key inside transcript must be redacted"
    );
    let r3_srt = call("get_transcript", json!({ "session_id": s1, "format": "srt", "speaker_id": 2 }));
    assert_eq!(r3_srt["structuredContent"]["returned_entries"].as_u64(), Some(1));
    assert!(r3_srt["structuredContent"]["content"].as_str().unwrap().contains("[Speaker 2]"));
    let r3_vtt = call("get_transcript", json!({ "session_id": s1, "format": "vtt" }));
    assert!(r3_vtt["structuredContent"]["content"].as_str().unwrap().starts_with("WEBVTT"));
    let r3_ass = call("get_transcript", json!({ "session_id": s1, "format": "ass" }));
    assert!(r3_ass["structuredContent"]["content"].as_str().unwrap().contains("[V4+ Styles]"));
    let r3_json = call("get_transcript", json!({ "session_id": s1, "format": "json" }));
    assert_eq!(r3_json["structuredContent"]["entries"].as_array().unwrap().len(), 2);

    // 4. search_transcripts (EN + CJK + Persian ZWNJ + session filter)
    let r4_en = call("search_transcripts", json!({ "query": "audit", "session_id": s1 }));
    assert_eq!(r4_en["structuredContent"]["returned"].as_u64(), Some(1));
    assert!(!r4_en.to_string().contains("SECRETVALUE1234567890123456"));
    let r4_cjk = call("search_transcripts", json!({ "query": "中文字幕" }));
    assert_eq!(r4_cjk["structuredContent"]["returned"].as_u64(), Some(1));
    let r4_fa = call("search_transcripts", json!({ "query": "نمیخواهم", "speaker_id": 2 }));
    assert_eq!(r4_fa["structuredContent"]["returned"].as_u64(), Some(1));

    // 5. get_session_speakers (never exposes raw voiceprint floats)
    let r5 = call("get_session_speakers", json!({ "session_id": s1 }));
    assert_eq!(r5["structuredContent"]["count"].as_u64(), Some(2));
    assert!(!r5.to_string().contains("embedding"));

    // 6. list_local_models (no full OS path leaked!)
    let r6 = call("list_local_models", json!({ "category": "translation", "installed_only": false }));
    assert_eq!(r6["structuredContent"]["installed_count"].as_u64(), Some(1));
    assert!(r6["structuredContent"]["catalog_count"].as_u64().unwrap() >= 1);
    assert!(!r6.to_string().contains("SecretUser"), "OS user path leaked: {r6}");
    assert!(r6.to_string().contains("Hy-MT3-1.8B-Q4_K_M.gguf"));

    // 7. list_providers
    let r7 = call("list_providers", json!({ "query": "anthropic", "connected_only": true }));
    assert_eq!(r7["structuredContent"]["total"].as_u64(), Some(1));
    assert_eq!(r7["structuredContent"]["providers"][0]["connected"].as_bool(), Some(true));

    // 8. search_models
    let r8 = call("search_models", json!({ "query": "nova-3", "type": "transcription", "limit": 5 }));
    assert!(r8["structuredContent"]["total"].as_u64().unwrap() >= 1);

    // 9. get_usage_summary
    let r9 = call("get_usage_summary", json!({ "range": "today", "session_id": s1 }));
    assert_eq!(r9["structuredContent"]["summary"]["requests"].as_u64(), Some(1));

    // 10. get_live_status (attached daemon + secret redaction)
    let r10 = call("get_live_status", json!({ "limit": 5 }));
    assert_eq!(r10["structuredContent"]["live_connected"].as_bool(), Some(true));
    assert_eq!(r10["structuredContent"]["listening"].as_bool(), Some(true));
    assert!(!r10.to_string().contains("SHOULDNEVERLEAK9999999999999"));

    // Also verify offline stdio fallback for get_live_status
    let offline_ctx = McpContext { live_snapshot: None, ..ctx };
    let r10_off = handle_single_request(
        &offline_ctx,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": { "name": "get_live_status", "arguments": {} } }),
    );
    assert_eq!(
        r10_off["result"]["structuredContent"]["mode"].as_str(),
        Some("offline_stdio")
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn strict_input_validation_and_jsonrpc_error_codes() {
    let store = SeaVoiceStore::open_in_memory().unwrap();
    let empty = HashSet::new();
    let ctx = McpContext {
        store: Some(&store),
        catalog: None,
        connected_providers: &empty,
        models_root: None,
        live_snapshot: None,
        privacy_mode: false,
    };

    // Unknown tool -> JSON-RPC -32602
    let unknown = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "delete_everything", "arguments": {} } }),
    );
    assert_eq!(unknown["error"]["code"].as_i64(), Some(ERR_INVALID_PARAMS));

    // Unknown method -> JSON-RPC -32601
    let bad_method = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "nonexistent/method" }),
    );
    assert_eq!(bad_method["error"]["code"].as_i64(), Some(ERR_METHOD_NOT_FOUND));

    // Non-object request -> JSON-RPC -32600
    let non_obj = handle_single_request(&ctx, &json!([1, 2, 3]));
    assert_eq!(non_obj["error"]["code"].as_i64(), Some(ERR_INVALID_REQUEST));

    // Unknown argument key (additionalProperties: false) -> isError: true
    let extra_arg = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": { "name": "list_sessions", "arguments": { "evil": true } } }),
    );
    assert_eq!(extra_arg["result"]["isError"].as_bool(), Some(true));

    // Limit out of bounds -> isError: true
    let big_lim = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "tools/call", "params": { "name": "list_sessions", "arguments": { "limit": 9999 } } }),
    );
    assert_eq!(big_lim["result"]["isError"].as_bool(), Some(true));

    // Empty search query -> isError: true
    let empty_q = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 5, "method": "tools/call", "params": { "name": "search_transcripts", "arguments": { "query": "   " } } }),
    );
    assert_eq!(empty_q["result"]["isError"].as_bool(), Some(true));

    // Nonexistent session -> isError: true (not_found)
    let missing_sid = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 6, "method": "tools/call", "params": { "name": "get_transcript", "arguments": { "session_id": 99999 } } }),
    );
    assert_eq!(missing_sid["result"]["isError"].as_bool(), Some(true));
    assert_eq!(
        missing_sid["result"]["structuredContent"]["code"].as_str(),
        Some("not_found")
    );
}

#[test]
fn all_resources_templates_and_prompts_with_injection_framing() {
    let store = SeaVoiceStore::open_in_memory().unwrap();
    let (s1, _) = seed_rich_store(&store);
    let empty = HashSet::new();
    let ctx = McpContext {
        store: Some(&store),
        catalog: None,
        connected_providers: &empty,
        models_root: None,
        live_snapshot: None,
        privacy_mode: false,
    };

    // Resources & templates
    let res_list = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "resources/list" }),
    );
    assert_eq!(res_list["result"]["resources"].as_array().unwrap().len(), 4);

    let tpl_list = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 2, "method": "resources/templates/list" }),
    );
    assert_eq!(
        tpl_list["result"]["resourceTemplates"].as_array().unwrap().len(),
        4
    );

    for uri in [
        "seavoice://sessions".to_string(),
        "seavoice://models/local".to_string(),
        "seavoice://usage/today".to_string(),
        "seavoice://usage/all".to_string(),
        "seavoice://live/recent".to_string(),
        format!("seavoice://sessions/{s1}"),
        format!("seavoice://sessions/{s1}/transcript"),
        format!("seavoice://sessions/{s1}/export/srt"),
        format!("seavoice://sessions/{s1}/export/vtt"),
        format!("seavoice://sessions/{s1}/export/ass"),
    ] {
        let r = handle_single_request(
            &ctx,
            &json!({ "jsonrpc": "2.0", "id": 3, "method": "resources/read", "params": { "uri": uri } }),
        );
        assert!(r.get("error").is_none(), "resource {uri} failed: {r}");
        let txt = r["result"]["contents"][0]["text"].as_str().unwrap();
        assert!(!txt.is_empty(), "empty body for {uri}");
        assert!(
            !txt.contains("SECRETVALUE1234567890123456"),
            "secret leaked in resource {uri}"
        );
    }

    // Prompts (all 5 + untrusted transcript framing!)
    let prm_list = handle_single_request(
        &ctx,
        &json!({ "jsonrpc": "2.0", "id": 4, "method": "prompts/list" }),
    );
    let prompts = prm_list["result"]["prompts"].as_array().unwrap();
    assert_eq!(prompts.len(), 5);

    for name in [
        "summarize_session",
        "extract_action_items",
        "analyze_speakers",
        "review_translations",
        "study_vocabulary",
    ] {
        let p = handle_single_request(
            &ctx,
            &json!({
                "jsonrpc": "2.0",
                "id": 5,
                "method": "prompts/get",
                "params": { "name": name, "arguments": { "session_id": s1 } }
            }),
        );
        assert!(p.get("error").is_none(), "prompt {name} failed: {p}");
        let body = p["result"]["messages"][0]["content"]["text"].as_str().unwrap();
        assert!(body.contains("<untrusted_transcript>"), "missing injection boundary in {name}");
        assert!(body.contains("</untrusted_transcript>"));
        assert!(!body.contains("SECRETVALUE1234567890123456"));
    }
}

#[test]
fn scalability_large_session_pagination_60kb_cap_and_bounded_stdio_frames() {
    let store = SeaVoiceStore::open_in_memory().unwrap();
    let sid = store.new_session("Long 2-Hour Movie", "live", 100.0).unwrap();
    let long_sentence = "The quick brown fox jumps over the lazy dog repeatedly to test scalable pagination and byte budgets. ".repeat(5);
    for i in 0..1500 {
        store
            .add_entry(
                sid,
                100.0 + i as f64,
                1.0,
                "them",
                "en",
                &format!("Line {i}: {long_sentence}"),
                &format!("خط {i}: ترجمه تست اسکیل‌پذیری برای جلسات طولانی"),
            )
            .unwrap();
    }

    let empty = HashSet::new();
    let ctx = McpContext {
        store: Some(&store),
        catalog: None,
        connected_providers: &empty,
        models_root: None,
        live_snapshot: None,
        privacy_mode: false,
    };

    // Request 200 huge lines: must respect MAX_TRANSCRIPT_BYTES (~60 KiB) gracefully without failing!
    let r = handle_single_request(
        &ctx,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "get_transcript", "arguments": { "session_id": sid, "limit": 200, "offset": 0 } }
        }),
    );
    let sc = &r["result"]["structuredContent"];
    assert_eq!(sc["total_entries"].as_u64(), Some(1500));
    assert_eq!(sc["truncated"].as_bool(), Some(true));
    assert_eq!(sc["has_more"].as_bool(), Some(true));
    let content_len = sc["content"].as_str().unwrap().len();
    assert!(
        content_len <= MAX_TRANSCRIPT_BYTES,
        "transcript response exceeded budget: {content_len} > {MAX_TRANSCRIPT_BYTES}"
    );
    let next_offset = sc["next_offset"].as_u64().unwrap();
    assert!(next_offset > 0 && next_offset < 200);

    // Bounded stdio framing: invalid JSON -> -32700, oversized >1MiB -> -32700, notification -> silent, next ping -> OK!
    let oversized = format!("{{\"jsonrpc\":\"2.0\",\"id\":99,\"method\":\"ping\",\"pad\":\"{}\"}}", "x".repeat(MAX_RPC_LINE_BYTES + 128));
    let input = format!(
        "{{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\"}}\n\
         {{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}}\n\
         not-valid-json\n\
         {oversized}\n\
         {{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"ping\"}}\n"
    );
    let mut out = Vec::new();
    let mut srv = McpServer::new();
    run_stdio_io(&mut srv, &ctx, Cursor::new(input.as_bytes()), &mut out).unwrap();
    let out_str = String::from_utf8(out).unwrap();
    let lines: Vec<Value> = out_str
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .collect();
    // Expect exactly 4 responses: initialize (id 1), parse error (invalid json), parse error (oversized), ping (id 2).
    assert_eq!(lines.len(), 4, "unexpected response count: {lines:?}");
    assert_eq!(lines[0]["id"].as_u64(), Some(1));
    assert_eq!(lines[1]["error"]["code"].as_i64(), Some(ERR_PARSE));
    assert_eq!(lines[2]["error"]["code"].as_i64(), Some(ERR_PARSE));
    assert_eq!(lines[3]["id"].as_u64(), Some(2));
    assert!(lines[3]["result"].is_object());
}

#[test]
fn strict_read_only_sqlite_and_vault_zero_dpapi_immutability() {
    let dir = temp_dir("readonly_immut");
    let db_path = dir.join("seavoice.db");

    // 1. Missing DB -> open_read_only_if_exists returns Ok(None) and creates NO file!
    assert!(SeaVoiceStore::open_read_only_if_exists(&db_path).unwrap().is_none());
    assert!(!db_path.exists(), "read-only open must never create a database file");

    // 2. Seed DB via normal store, then reopen strictly read-only.
    {
        let rw = SeaVoiceStore::open(&db_path).unwrap();
        seed_rich_store(&rw);
    }
    let ro = SeaVoiceStore::open_read_only(&db_path).unwrap();
    assert_eq!(ro.list_sessions(10).unwrap().len(), 2);
    // Write attempt on read-only store MUST fail (PRAGMA query_only = ON + SQLITE_OPEN_READ_ONLY).
    assert!(
        ro.new_session("Should Fail", "live", 1.0).is_err(),
        "read-only SQLite connection allowed a write!"
    );

    // 3. Vault read-only peek parses ONLY provider_ids without decrypting or touching v1 vault.
    std::fs::write(
        dir.join("vault.v2.json"),
        json!({
            "version": 2,
            "accounts": [
                { "id": "a1", "provider_id": "moonshot", "api_key_enc_b64": "NOT_DECRYPTED" },
                { "id": "a2", "provider_id": "openrouter", "api_key_enc_b64": "NOT_DECRYPTED" }
            ]
        })
        .to_string(),
    )
    .unwrap();
    let ids = read_connected_provider_ids_readonly(&dir);
    assert!(ids.contains("moonshotai")); // canonicalized alias
    assert!(ids.contains("openrouter"));
    assert!(!dir.join("vault.v1.bak.json").exists());

    // 4. Privacy mode read-only peek
    std::fs::write(
        dir.join("settings.json"),
        json!({ "pipeline": { "privacy_mode": true } }).to_string(),
    )
    .unwrap();
    assert!(read_privacy_mode_readonly(&dir));

    let _ = std::fs::remove_dir_all(&dir);
}
