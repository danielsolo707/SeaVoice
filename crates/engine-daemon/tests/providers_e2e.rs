//! End-to-end integration tests for the full models.dev v2 catalog, Vault v2 multi-account
//! DPAPI store, custom relays, SSRF protection, token auth enforcement, Privacy Mode hard lock,
//! budget caps, multi-account 429 cooldown rotation, Anthropic/Responses SSE streaming, and MCP.

use axum::{
    body::Body,
    http::{HeaderMap, StatusCode},
    response::Response,
    routing::post,
    Json, Router,
};
use engine_daemon::{
    build_router, handle_mcp_request_with_providers, pipeline, DaemonState, DAEMON_TOKEN_HEADER,
};
use engine_providers::ModelType;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "seavoice_prov_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&p);
    let _ = std::fs::create_dir_all(&p);
    p
}

async fn spawn_daemon(
    tag: &str,
) -> (
    String,
    String,
    Arc<DaemonState>,
    tokio::task::JoinHandle<()>,
) {
    let dir = temp_dir(tag);
    let st = DaemonState::new(Some(dir.join("e2e.db")), false).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let tok = st.auth_token.clone();
    let st_c = st.clone();
    let h = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(st_c)).await;
    });
    (format!("http://{addr}"), tok, st, h)
}

#[tokio::test]
async fn catalog_contains_full_models_dev_and_voice_overlay() {
    let (base, tok, _st, srv) = spawn_daemon("catalog").await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();

    let status: Value = c
        .get(format!("{base}/api/catalog/status"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status["ok"], true);
    assert!(status["meta"]["provider_count"].as_u64().unwrap() >= 330);
    assert!(status["meta"]["model_count"].as_u64().unwrap() >= 11_000);

    // Voice overlay providers must exist even though missing upstream on models.dev
    for pid in ["deepgram", "soniox", "assemblyai", "cartesia", "ollama"] {
        let det: Value = c
            .get(format!("{base}/api/catalog/providers/{pid}"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(det["ok"], true, "overlay provider '{pid}' must exist");
    }

    // Search ASR models specifically
    let asr: Value = c
        .get(format!(
            "{base}/api/catalog/models/search?type=transcription&q=nova-3"
        ))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(asr["ok"], true);
    assert!(asr["total"].as_u64().unwrap() >= 1);

    // Verify all 8 model types are represented in the catalog meta counts
    let tc = status["meta"]["type_counts"].as_object().unwrap();
    for t in [
        "chat",
        "transcription",
        "speech",
        "realtime",
        "embedding",
        "image",
        "video",
        "decision",
    ] {
        assert!(
            tc.get(t).and_then(|v| v.as_u64()).unwrap_or(0) > 0,
            "missing model type {t}"
        );
    }

    srv.abort();
}

#[tokio::test]
async fn vault_v2_auth_guard_blank_key_preserve_and_atomic_failover() {
    let (base, tok, st, srv) = spawn_daemon("vault_v2").await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();

    // Sensitive reads and mutations MUST return 401 without X-SeaVoice-Token
    assert_eq!(
        c.get(format!("{base}/api/vault/v2/accounts"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        c.get(format!("{base}/api/providers/custom"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        c.get(format!("{base}/api/usage/summary"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        c.get(format!("{base}/api/models/prefs"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // Create account #1
    let a1: Value = c
        .post(format!("{base}/api/vault/v2/accounts"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "openai",
            "label": "Work",
            "api_key": "sk-test-first-key-1234567890",
            "activate": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(a1["ok"], true);
    let id1 = a1["account"]["id"].as_str().unwrap().to_string();
    assert!(
        !a1.to_string().contains("1234567890"),
        "raw secret must never leak"
    );

    // An account ID cannot be patched through a different provider namespace.
    let mismatch = c
        .patch(format!("{base}/api/vault/v2/accounts/{id1}"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "anthropic",
            "label": "Cross-provider attempt",
            "api_key": "sk-must-not-replace-openai-key"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(mismatch.status(), StatusCode::BAD_REQUEST);
    assert_eq!(
        st.vault_v2
            .get_active_credential("openai", &[], false)
            .unwrap()
            .api_key,
        "sk-test-first-key-1234567890"
    );

    // Edit with blank api_key MUST preserve existing key!
    let edit: Value = c
        .patch(format!("{base}/api/vault/v2/accounts/{id1}"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "openai",
            "label": "Work Renamed",
            "api_key": ""
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(edit["ok"], true);
    assert_eq!(edit["account"]["has_key"], true);
    assert_eq!(edit["account"]["label"], "Work Renamed");
    let cred = st
        .vault_v2
        .get_active_credential("openai", &[], false)
        .unwrap();
    assert_eq!(cred.api_key, "sk-test-first-key-1234567890");

    // Create account #2 (becomes active)
    let a2: Value = c
        .post(format!("{base}/api/vault/v2/accounts"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "openai",
            "label": "Personal",
            "api_key": "sk-test-second-key-0987654321",
            "activate": true
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let id2 = a2["account"]["id"].as_str().unwrap().to_string();

    // Deleting active account #2 MUST atomically fail over active flag back to #1
    let del: Value = c
        .delete(format!("{base}/api/vault/v2/accounts/{id2}"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del["ok"], true);
    assert_eq!(del["removed"], true);
    assert_eq!(del["replacement_id"].as_str(), Some(id1.as_str()));

    srv.abort();
}

#[tokio::test]
async fn custom_provider_crud_and_ssrf_block() {
    let (base, tok, _st, srv) = spawn_daemon("custom_ssrf").await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();

    // SSRF guard must block cloud metadata IP
    let ssrf_resp = c
        .post(format!("{base}/api/providers/discover-models"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "custom-probe",
            "base_url": "http://169.254.169.254/latest/meta-data"
        }))
        .send()
        .await
        .unwrap();
    assert!(
        !ssrf_resp.status().is_success(),
        "SSRF metadata URL must be rejected"
    );

    // Saved secret headers must not follow a caller-supplied host override, even
    // when the caller provides a new API key (the saved Authorization header is separate).
    let saved: Value = c
        .post(format!("{base}/api/vault/v2/accounts"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "openai",
            "label": "Header-bound account",
            "api_key": "sk-stored-openai-key",
            "base_url": "http://127.0.0.1:65500/v1",
            "extra_headers": { "Authorization": "Bearer stored-header-secret" }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let account_id = saved["account"]["id"].as_str().unwrap();
    let test_override = c
        .post(format!("{base}/api/providers/test"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "openai",
            "account_id": account_id,
            "api_key": "sk-explicit-new-key",
            "base_url": "http://127.0.0.1:65499/v1",
            "model_id": "gpt-4o-mini"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(test_override.status(), StatusCode::BAD_REQUEST);
    let discover_override = c
        .post(format!("{base}/api/providers/discover-models"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "openai",
            "account_id": account_id,
            "api_key": "sk-explicit-new-key",
            "base_url": "http://127.0.0.1:65499/v1"
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(discover_override.status(), StatusCode::BAD_REQUEST);

    // Create custom relay
    let created: Value = c
        .post(format!("{base}/api/providers/custom"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "id": "",
            "name": "My Local Relay",
            "protocol": "chat-completions",
            "base_url": "http://127.0.0.1:9999/v1",
            "auth_header_mode": "bearer",
            "extra_headers": { "X-Team": "alpha" },
            "models": [{ "id": "relay-fast", "model_type": "chat" }]
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["ok"], true);
    let cid = created["provider"]["id"].as_str().unwrap().to_string();

    // Sanitized export must contain custom provider without any Authorization/api-key secrets
    let exp: Value = c
        .get(format!("{base}/api/providers/config/export"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(exp.to_string().contains("My Local Relay"));
    assert!(!exp.to_string().to_lowercase().contains("authorization"));

    // Delete custom relay
    let del: Value = c
        .delete(format!("{base}/api/providers/custom/{cid}"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(del["removed"], true);

    srv.abort();
}

#[tokio::test]
async fn multi_account_429_rotation_anthropic_sse_and_usage_recording() {
    let seen_calls = Arc::new(AtomicUsize::new(0));
    let sc = seen_calls.clone();
    let mock = Router::new()
        .route(
            "/v1/messages",
            post(move |headers: HeaderMap, Json(body): Json<Value>| {
                let sc = sc.clone();
                async move {
                    let n = sc.fetch_add(1, Ordering::SeqCst);
                    let key = headers
                        .get("x-api-key")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if n == 0 && key == "sk-ant-rate-limited-1111" {
                        return Response::builder()
                            .status(StatusCode::TOO_MANY_REQUESTS)
                            .header("retry-after", "60")
                            .body(Body::from(r#"{"error":{"message":"rate limit"}}"#))
                            .unwrap();
                    }
                    if body.get("stream").and_then(|v| v.as_bool()).unwrap_or(false) {
                        let sse = concat!(
                            "event: message_start\n",
                            "data: {\"type\":\"message_start\",\"message\":{\"usage\":{\"input_tokens\":40,\"cache_read_input_tokens\":10}}}\n\n",
                            "event: content_block_delta\n",
                            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"سلام \"}}\n\n",
                            "event: content_block_delta\n",
                            "data: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"دنیا\"}}\n\n",
                            "event: message_delta\n",
                            "data: {\"type\":\"message_delta\",\"usage\":{\"output_tokens\":12}}\n\n",
                            "event: message_stop\n",
                            "data: {\"type\":\"message_stop\"}\n\n"
                        );
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "text/event-stream")
                            .body(Body::from(sse))
                            .unwrap()
                    } else {
                        let payload = json!({
                            "content": [{ "type": "text", "text": "سلام دنیا" }],
                            "usage": { "input_tokens": 40, "output_tokens": 12 }
                        });
                        Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", "application/json")
                            .body(Body::from(payload.to_string()))
                            .unwrap()
                    }
                }
            }),
        )
        .route(
            "/v1/chat/completions",
            post(|| async {
                Json(json!({
                    "choices": [{ "message": { "content": "OK" } }],
                    "usage": { "prompt_tokens": 5, "completion_tokens": 2 }
                }))
            }),
        );
    let m_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let m_addr = m_listener.local_addr().unwrap();
    let m_srv = tokio::spawn(async move {
        let _ = axum::serve(m_listener, mock).await;
    });

    let (base, tok, st, srv) = spawn_daemon("rotation_sse").await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();

    // Add 2 Anthropic accounts pointed at mock server
    for (label, key, active) in [
        ("Primary", "sk-ant-rate-limited-1111", true),
        ("Backup", "sk-ant-healthy-2222", false),
    ] {
        let r = c
            .post(format!("{base}/api/vault/v2/accounts"))
            .header(DAEMON_TOKEN_HEADER, &tok)
            .json(&json!({
                "provider_id": "anthropic",
                "label": label,
                "api_key": key,
                "base_url": format!("http://{m_addr}/v1"),
                "activate": active
            }))
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success());
    }

    // Call /api/translate with streaming enabled via Anthropic messages protocol
    let tr: Value = c
        .post(format!("{base}/api/translate"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "anthropic",
            "model": "claude-sonnet-4-5",
            "text": "Hello world",
            "source_lang": "en",
            "target_lang": "fa"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tr["ok"], true, "translation failed: {tr}");
    assert_eq!(tr["translation"], "سلام دنیا");
    assert_eq!(
        seen_calls.load(Ordering::SeqCst),
        2,
        "must rotate from 429 account #1 to account #2"
    );

    // Also verify real Anthropic `messages` SSE streaming via live_pro
    {
        let mut cfg = st.pipeline_cfg.lock();
        cfg.translation_tier = "cloud-api".into();
        cfg.translation_provider_id = "anthropic".into();
        cfg.translation_model = "claude-sonnet-4-5".into();
        cfg.streaming = true;
    }
    let (stream_tr, _ms, cached) = engine_daemon::live_pro::translate_with_streaming_and_context(
        &st,
        999,
        "them",
        "Hello streaming world",
        "en",
        "fa",
        &[],
        "",
    )
    .await
    .expect("Anthropic SSE streaming must succeed");
    assert!(!cached);
    assert_eq!(stream_tr, "سلام دنیا");
    assert_eq!(
        seen_calls.load(Ordering::SeqCst),
        3,
        "cooled-down account #1 must be skipped"
    );

    // Usage event must be persisted
    let usage: Value = c
        .get(format!("{base}/api/usage/summary?range=today"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(usage["ok"], true);
    assert!(usage["summary"]["requests"].as_u64().unwrap() >= 1);

    // Privacy Mode hard lock MUST block cloud translation & cloud ASR
    let mut cfg = pipeline::PipelineConfig::default();
    cfg.privacy_mode = true;
    cfg.asr_tier = "cloud-api".into();
    cfg.asr_provider_id = "groq".into();
    let wav = pipeline::encode_wav_16k_mono(&vec![0.05f32; 800], 16_000);
    let asr_err = pipeline::transcribe_wav_bytes_routed(
        &st.http,
        &st.vault,
        Some(&st.vault_v2),
        Some(&st.catalog),
        &cfg,
        wav,
        None,
        None,
    )
    .await;
    assert!(asr_err.is_err(), "Privacy Mode must block cloud ASR");
    assert!(asr_err.unwrap_err().contains("Privacy Mode"));

    // MCP read-only provider/model/usage tools must return zero secrets
    let list_res = handle_mcp_request_with_providers(
        &st.store.lock(),
        Some(&st.catalog),
        Some(&st.vault_v2),
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": { "name": "list_providers", "arguments": { "query": "anthropic" } } }),
    );
    let list_text = list_res["result"]["content"][0]["text"].as_str().unwrap();
    assert!(list_text.contains("anthropic"));
    assert!(!list_text.contains("sk-ant-"));

    let _ = ModelType::Chat; // ensure public re-export compiles
    m_srv.abort();
    srv.abort();
}

#[tokio::test]
async fn privacy_mode_and_budget_cap_block_cloud_translation() {
    let (base, tok, st, srv) = spawn_daemon("privacy_budget").await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();

    // Turn on Privacy Mode -> /api/translate to OpenAI must fail immediately
    {
        let mut cfg = st.pipeline_cfg.lock();
        cfg.privacy_mode = true;
    }
    let resp = c
        .post(format!("{base}/api/translate"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "openai",
            "model": "gpt-4o-mini",
            "text": "Hello",
            "target_lang": "fa"
        }))
        .send()
        .await
        .unwrap();
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], false);
    assert!(body["error"]
        .as_str()
        .unwrap_or("")
        .to_lowercase()
        .contains("privacy"));

    // Turn off Privacy Mode, seed usage above daily cap with pause-cloud -> must block!
    {
        let mut cfg = st.pipeline_cfg.lock();
        cfg.privacy_mode = false;
        cfg.budget_daily_usd = Some(0.01);
        cfg.budget_action = "pause-cloud".into();
    }
    let _ = st
        .store
        .lock()
        .add_usage_event(&engine_storage::UsageEventRow {
            id: 0,
            session_id: None,
            ts: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_secs_f64(),
            task: "live".into(),
            provider_id: "openai".into(),
            account_id: None,
            model_id: "gpt-4o-mini".into(),
            variant: None,
            input_tokens: 1000,
            output_tokens: 500,
            reasoning_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            audio_seconds: 0.0,
            cost_usd: 0.05,
            latency_ms: 100,
            ttft_ms: 50,
            status: "ok".into(),
            error_kind: None,
        });
    let resp2: Value = c
        .post(format!("{base}/api/translate"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({
            "provider_id": "openai",
            "model": "gpt-4o-mini",
            "text": "Hello",
            "target_lang": "fa"
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(resp2["ok"], false);
    assert!(resp2["error"]
        .as_str()
        .unwrap_or("")
        .to_lowercase()
        .contains("budget"));

    srv.abort();
}

#[tokio::test]
async fn external_catalog_excludes_local_providers_and_oauth_presets_are_builtin() {
    let (base, tok, _st, srv) = spawn_daemon("ext_catalog_oauth").await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();

    // External APIs catalog must exclude self-hosted/local runtimes by default.
    let ext: Value = c
        .get(format!("{base}/api/catalog/providers?limit=500"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ext["ok"], true);
    let ids: Vec<&str> = ext["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap_or(""))
        .collect();
    for local in [
        "ollama",
        "lmstudio",
        "atomic-chat",
        "lynkr",
        "privatemode-ai",
        "qvac",
    ] {
        assert!(
            !ids.contains(&local),
            "local provider '{local}' leaked into External APIs catalog"
        );
    }
    assert!(
        ids.contains(&"openrouter"),
        "cloud provider openrouter missing"
    );
    assert!(
        ids.contains(&"ollama-cloud"),
        "cloud provider ollama-cloud must be kept"
    );

    // Explicit opt-in still returns local providers (for Local Providers panel).
    let with_local: Value = c
        .get(format!(
            "{base}/api/catalog/providers?include_local=true&limit=500"
        ))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ids2: Vec<&str> = with_local["providers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["id"].as_str().unwrap_or(""))
        .collect();
    assert!(ids2.contains(&"ollama") && ids2.contains(&"lmstudio"));

    // Built-in OAuth presets: OpenRouter PKCE key exchange, GitHub Copilot device flow.
    let or: Value = c
        .get(format!("{base}/api/oauth/presets?provider_id=openrouter"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(or["ok"], true);
    let presets = or["presets"].as_array().unwrap();
    assert_eq!(presets[0]["method_id"], "openrouter-pkce");
    assert_eq!(presets[0]["flow"], "pkce-key-exchange");
    assert_eq!(
        presets[0]["token_url"],
        "https://openrouter.ai/api/v1/auth/keys"
    );

    let gh: Value = c
        .get(format!(
            "{base}/api/oauth/presets?provider_id=github-copilot"
        ))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(gh["ok"], true);
    assert_eq!(gh["presets"][0]["flow"], "device");

    // Anthropic has no standalone OAuth preset -> API key only.
    let ant: Value = c
        .get(format!("{base}/api/oauth/presets?provider_id=anthropic"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(ant["presets"].as_array().unwrap().len(), 0);

    // Models endpoint can return the full 663-model OpenRouter catalog (> 300).
    let models: Value = c
        .get(format!(
            "{base}/api/catalog/providers/openrouter/models?limit=1000"
        ))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(models["ok"], true);
    assert!(models["models"].as_array().unwrap().len() > 300);

    srv.abort();
}

#[tokio::test]
async fn http_mcp_opt_in_localhost_auth_and_live_status() {
    let (base, tok, st, srv) = spawn_daemon("http_mcp").await;
    let c = reqwest::Client::builder().no_proxy().build().unwrap();

    // 1. /mcp and /api/mcp/info MUST reject unauthenticated requests (401)
    assert_eq!(
        c.post(format!("{base}/mcp"))
            .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        c.get(format!("{base}/api/mcp/info"))
            .send()
            .await
            .unwrap()
            .status(),
        StatusCode::UNAUTHORIZED
    );

    // 2. Disabled by default -> authenticated POST /mcp returns 403
    let disabled = c
        .post(format!("{base}/mcp"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(disabled.status(), StatusCode::FORBIDDEN);

    // 3. /api/mcp/info never exposes raw daemon token; /api/mcp/self-check passes
    let info: Value = c
        .get(format!("{base}/api/mcp/info"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(info["ok"], true);
    assert_eq!(info["http_enabled"], false);
    assert_eq!(info["tool_count"], 10);
    assert!(!info.to_string().contains(&tok), "daemon token must not appear in /api/mcp/info");

    let chk: Value = c
        .post(format!("{base}/api/mcp/self-check"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(chk["ok"], true);
    assert_eq!(chk["tool_count"], 10);

    // 4. Enable opt-in Streamable HTTP /mcp via authenticated toggle
    let tog: Value = c
        .post(format!("{base}/api/mcp/http-toggle"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .json(&json!({ "enabled": true }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(tog["ok"], true);
    assert_eq!(tog["http_enabled"], true);

    // 5. Evil Origin must still be blocked (403)
    let bad_origin = c
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {tok}"))
        .header("Origin", "https://evil.example")
        .json(&json!({"jsonrpc":"2.0","id":1,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_origin.status(), StatusCode::FORBIDDEN);

    // 6. Publish a live cue and query get_live_status + initialize + notifications/initialized over HTTP /mcp
    st.record_and_broadcast(engine_daemon::LiveSubtitleLine {
        id: 42,
        speaker: "spk:1".into(),
        original: "Testing live HTTP MCP".into(),
        translation: "تست زنده MCP روی HTTP".into(),
        lang: "en".into(),
        partial: false,
    });

    let init_resp = c
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {tok}"))
        .header("MCP-Protocol-Version", "2025-11-25")
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-11-25" }
        }))
        .send()
        .await
        .unwrap();
    assert_eq!(init_resp.status(), StatusCode::OK);
    assert_eq!(
        init_resp
            .headers()
            .get("mcp-protocol-version")
            .and_then(|v| v.to_str().ok()),
        Some("2025-11-25")
    );

    let notif = c
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {tok}"))
        .json(&json!({ "jsonrpc": "2.0", "method": "notifications/initialized" }))
        .send()
        .await
        .unwrap();
    assert_eq!(notif.status(), StatusCode::ACCEPTED);

    let live: Value = c
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {tok}"))
        .json(&json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": { "name": "get_live_status", "arguments": { "limit": 5 } }
        }))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(live["result"]["isError"], false);
    assert_eq!(live["result"]["structuredContent"]["live_connected"], true);
    assert!(live["result"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Testing live HTTP MCP"));

    // 7. Unsupported MCP-Protocol-Version header -> 400
    let bad_ver = c
        .post(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {tok}"))
        .header("MCP-Protocol-Version", "1999-01-01")
        .json(&json!({"jsonrpc":"2.0","id":3,"method":"ping"}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad_ver.status(), StatusCode::BAD_REQUEST);

    // 8. GET /mcp -> 405 Method Not Allowed
    let get_mcp = c
        .get(format!("{base}/mcp"))
        .header("Authorization", format!("Bearer {tok}"))
        .send()
        .await
        .unwrap();
    assert_eq!(get_mcp.status(), StatusCode::METHOD_NOT_ALLOWED);

    srv.abort();
}
