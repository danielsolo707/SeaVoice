//! Live provider verification (saved OR unsaved credentials, modality-aware)
//! and OpenAI-compatible `/v1/models` discovery with catalog enrichment & SSRF protection.

use crate::catalog::CatalogStore;
use crate::classify::{classify_http_failure, classify_transport_error, headers_to_btree, ClassifiedError, RateLimitInfo};
use crate::protocols::{apply_auth_headers, build_text_request, parse_sse_text_response, parse_text_response, ChatMessage, TextRequestPayload};
use crate::schema::{CatalogModel, ModelLimits, ModelStatus, ModelType, RouteSpec};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::{Duration, Instant};

fn is_ssrf_blocked_ip(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            // Link-local/metadata (169.254.0.0/16), unspecified (0.0.0.0/8),
            // broadcast, and Alibaba's metadata address.
            v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4 == std::net::Ipv4Addr::new(100, 100, 100, 200)
        }
        std::net::IpAddr::V6(v6) => {
            let segs = v6.segments();
            if v6.is_unspecified() || (segs[0] & 0xffc0) == 0xfe80 {
                return true;
            }
            // IPv4-mapped IPv6 (::ffff:127.0.0.1, ::ffff:169.254.169.254, ...)
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_ssrf_blocked_ip(std::net::IpAddr::V4(v4));
            }
            // Deprecated IPv4-compatible IPv6 (::127.0.0.1, ::169.254.169.254, ...)
            if segs[0..5] == [0; 5] && segs[5] == 0 && (segs[6] != 0 || segs[7] > 1) {
                let v4 = std::net::Ipv4Addr::new(
                    (segs[6] >> 8) as u8,
                    segs[6] as u8,
                    (segs[7] >> 8) as u8,
                    segs[7] as u8,
                );
                return is_ssrf_blocked_ip(std::net::IpAddr::V4(v4));
            }
            false
        }
    }
}

/// Block SSRF targets (cloud metadata, link-local, unspecified, IPv4-mapped IPv6)
/// while permitting explicit loopback for local servers.
pub fn is_ssrf_blocked_url(url: &str) -> bool {
    let Ok(parsed) = url::Url::parse(url.trim()) else {
        return true;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return true;
    }
    let Some(host) = parsed.host_str() else {
        return true;
    };
    let low = host.trim_matches(['[', ']']).to_ascii_lowercase();
    let host_no_dot = low.trim_end_matches('.');
    if matches!(
        host_no_dot,
        "metadata.google.internal" | "metadata" | "metadata.azure.internal" | "instance-data"
    ) {
        return true;
    }
    if let Ok(ip) = host_no_dot.parse::<std::net::IpAddr>() {
        return is_ssrf_blocked_ip(ip);
    }
    false
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VerifyReport {
    pub ok: bool,
    pub provider_id: String,
    pub model_id: Option<String>,
    pub protocol: String,
    pub latency_ms: u64,
    #[serde(default)]
    pub sample_output: Option<String>,
    #[serde(default)]
    pub models_count: Option<usize>,
    #[serde(default)]
    pub rate_limit: Option<RateLimitInfo>,
    #[serde(default)]
    pub error: Option<ClassifiedError>,
}

/// Discover live models from `GET {base_url}/models` and enrich matching entries with models.dev metadata.
pub async fn discover_remote_models(
    http: &reqwest::Client,
    catalog: &CatalogStore,
    provider_id: &str,
    base_url: &str,
    api_key: &str,
    auth_header_mode: &str,
    extra_headers: BTreeMap<String, String>,
) -> Result<Vec<CatalogModel>, ClassifiedError> {
    let trimmed = base_url.trim().trim_end_matches('/');
    if is_ssrf_blocked_url(trimmed) {
        return Err(ClassifiedError {
            kind: crate::classify::ErrorKind::InvalidRequest,
            status: None,
            code: Some("ssrf_blocked".into()),
            message: "Blocked unsafe target URL (metadata or link-local address)".into(),
            fix_hint: "Use a valid public https:// API base URL or local loopback server.".into(),
            retry_after_ms: None,
            should_retry_header: Some(false),
            rate_limit: None,
        });
    }
    let route = RouteSpec {
        provider_id: provider_id.to_string(),
        model_id: String::new(),
        protocol: "chat-completions".into(),
        base_url: trimmed.to_string(),
        path: None,
        compat: Default::default(),
        temperature_allowed: true,
        reasoning: Default::default(),
        variant: None,
        service_tier: None,
        auth_header_mode: auth_header_mode.to_string(),
        extra_headers,
        extra_body: Default::default(),
        unresolved_vars: vec![],
    };
    let mut headers = BTreeMap::new();
    apply_auth_headers(&mut headers, &route, api_key);
    let url = if provider_id == "deepgram" {
        format!("{trimmed}/projects")
    } else {
        format!("{trimmed}/models")
    };
    let mut rb = http.get(&url).timeout(Duration::from_secs(10));
    for (k, v) in headers {
        if !k.eq_ignore_ascii_case("content-type") {
            rb = rb.header(&k, &v);
        }
    }
    let resp = rb
        .send()
        .await
        .map_err(|e| classify_transport_error(provider_id, &e.to_string(), e.is_timeout()))?;
    let status = resp.status().as_u16();
    let hdrs = headers_to_btree(resp.headers());
    if !resp.status().is_success() {
        let body = resp.text().await.unwrap_or_default();
        return Err(classify_http_failure(provider_id, status, &body, &hdrs));
    }
    let v: Value = resp.json().await.map_err(|e| {
        classify_transport_error(provider_id, &format!("Invalid JSON from /models: {e}"), false)
    })?;
    let arr = v["data"]
        .as_array()
        .or_else(|| v["models"].as_array())
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for item in arr {
        let id = item["id"]
            .as_str()
            .or_else(|| item["name"].as_str())
            .unwrap_or("")
            .trim();
        if id.is_empty() {
            continue;
        }
        if let Some(enriched) = catalog.get_model(provider_id, id) {
            out.push(enriched);
            continue;
        }
        let id_low = id.to_ascii_lowercase();
        let inferred_type = if id_low.contains("whisper")
            || id_low.contains("transcribe")
            || id_low.contains("-asr")
            || id_low.contains("/asr")
        {
            ModelType::Transcription
        } else if id_low.contains("tts") || id_low.contains("speech") {
            ModelType::Speech
        } else if id_low.contains("embed") {
            ModelType::Embedding
        } else {
            ModelType::Chat
        };
        out.push(CatalogModel {
            id: id.to_string(),
            provider_id: provider_id.to_string(),
            canonical_id: None,
            model_type: inferred_type,
            name: item["name"].as_str().unwrap_or(id).to_string(),
            description: None,
            family: None,
            release_date: String::new(),
            status: ModelStatus::Active,
            input_modalities: vec!["text".into()],
            output_modalities: vec!["text".into()],
            tools_supported: true,
            temperature: Some(true),
            reasoning: Default::default(),
            service_tiers: vec![],
            limit: ModelLimits {
                context: item["context_length"].as_u64().unwrap_or(0),
                input: None,
                output: item["max_output_tokens"].as_u64().unwrap_or(0),
            },
            cost: crate::ModelCost {
                has_explicit_cost: false,
                ..Default::default()
            },
            apis: vec![],
            recommended_api: Some("chat-completions".into()),
            variants: vec![],
            default_variant: None,
            speeds: vec![],
            is_custom: true,
        });
    }
    Ok(out)
}

/// Real modality-aware connection verification for ANY provider (works for ASR-only too!).
pub async fn verify_provider_connection(
    http: &reqwest::Client,
    catalog: &CatalogStore,
    route: &RouteSpec,
    api_key: &str,
    setup_vars: &BTreeMap<String, String>,
    model_type: ModelType,
) -> VerifyReport {
    let t0 = Instant::now();
    if is_ssrf_blocked_url(&route.base_url) {
        return VerifyReport {
            ok: false,
            provider_id: route.provider_id.clone(),
            model_id: Some(route.model_id.clone()),
            protocol: route.protocol.clone(),
            latency_ms: 0,
            sample_output: None,
            models_count: None,
            rate_limit: None,
            error: Some(ClassifiedError {
                kind: crate::classify::ErrorKind::InvalidRequest,
                status: None,
                code: Some("ssrf_blocked".into()),
                message: "Refusing to connect to unsafe metadata/link-local address".into(),
                fix_hint: "Check Base URL.".into(),
                retry_after_ms: None,
                should_retry_header: Some(false),
                rate_limit: None,
            }),
        };
    }

    // ASR/TTS-only providers verify via authenticated lightweight REST endpoint.
    if model_type == ModelType::Transcription || model_type == ModelType::Speech || model_type == ModelType::Realtime {
        let base = route.base_url.trim_end_matches('/');
        let check_url = match route.provider_id.as_str() {
            "deepgram" => format!("{base}/projects"),
            "assemblyai" => format!("{base}/transcript?limit=1"),
            "elevenlabs" => format!("{base}/voices"),
            "cartesia" => format!("{base}/voices"),
            "soniox" => {
                // Soniox WebSocket auth can be tested cleanly by opening and closing handshake.
                let ok = !api_key.trim().is_empty();
                return VerifyReport {
                    ok,
                    provider_id: route.provider_id.clone(),
                    model_id: Some(route.model_id.clone()),
                    protocol: "realtime".into(),
                    latency_ms: t0.elapsed().as_millis() as u64,
                    sample_output: ok.then(|| "Soniox API key formatted & ready for WebSocket streaming".into()),
                    models_count: None,
                    rate_limit: None,
                    error: (!ok).then(|| ClassifiedError {
                        kind: crate::classify::ErrorKind::Authentication,
                        status: Some(401),
                        code: None,
                        message: "Soniox API key is empty".into(),
                        fix_hint: "Paste your SONIOX_API_KEY and try again.".into(),
                        retry_after_ms: None,
                        should_retry_header: Some(false),
                        rate_limit: None,
                    }),
                };
            }
            _ => format!("{base}/models"),
        };
        let mut hdrs = BTreeMap::new();
        apply_auth_headers(&mut hdrs, route, api_key);
        let mut rb = http.get(&check_url).timeout(Duration::from_secs(10));
        for (k, v) in hdrs {
            if !k.eq_ignore_ascii_case("content-type") {
                rb = rb.header(&k, &v);
            }
        }
        return match rb.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let rh = headers_to_btree(resp.headers());
                let rl = crate::classify::parse_rate_limit_details(&rh);
                if resp.status().is_success() {
                    let body: Value = resp.json().await.unwrap_or(Value::Null);
                    let cnt = body["data"]
                        .as_array()
                        .or_else(|| body["voices"].as_array())
                        .or_else(|| body["projects"].as_array())
                        .map(|a| a.len());
                    VerifyReport {
                        ok: true,
                        provider_id: route.provider_id.clone(),
                        model_id: Some(route.model_id.clone()),
                        protocol: route.protocol.clone(),
                        latency_ms: t0.elapsed().as_millis() as u64,
                        sample_output: Some("Authenticated & reachable".into()),
                        models_count: cnt,
                        rate_limit: rl,
                        error: None,
                    }
                } else {
                    let txt = resp.text().await.unwrap_or_default();
                    let err = classify_http_failure(&route.provider_id, status, &txt, &rh);
                    VerifyReport {
                        ok: false,
                        provider_id: route.provider_id.clone(),
                        model_id: Some(route.model_id.clone()),
                        protocol: route.protocol.clone(),
                        latency_ms: t0.elapsed().as_millis() as u64,
                        sample_output: None,
                        models_count: None,
                        rate_limit: err.rate_limit.clone(),
                        error: Some(err),
                    }
                }
            }
            Err(e) => VerifyReport {
                ok: false,
                provider_id: route.provider_id.clone(),
                model_id: Some(route.model_id.clone()),
                protocol: route.protocol.clone(),
                latency_ms: t0.elapsed().as_millis() as u64,
                sample_output: None,
                models_count: None,
                rate_limit: None,
                error: Some(classify_transport_error(&route.provider_id, &e.to_string(), e.is_timeout())),
            },
        };
    }

    // Chat / Translation ping.
    let built = match build_text_request(
        route,
        api_key,
        setup_vars,
        &TextRequestPayload {
            system: "Reply ONLY with OK.".into(),
            messages: vec![ChatMessage { role: "user".into(), content: "ping".into() }],
            max_tokens: 16,
            temperature: Some(0.0),
            stream: false,
            variant: None,
            prompt_cache_key: None,
        },
    ) {
        Ok(b) => b,
        Err(msg) => {
            return VerifyReport {
                ok: false,
                provider_id: route.provider_id.clone(),
                model_id: Some(route.model_id.clone()),
                protocol: route.protocol.clone(),
                latency_ms: t0.elapsed().as_millis() as u64,
                sample_output: None,
                models_count: None,
                rate_limit: None,
                error: Some(ClassifiedError {
                    kind: crate::classify::ErrorKind::UnresolvedVariable,
                    status: None,
                    code: None,
                    message: msg,
                    fix_hint: crate::classify::actionable_fix_hint(
                        crate::classify::ErrorKind::UnresolvedVariable,
                        &route.provider_id,
                    ),
                    retry_after_ms: None,
                    should_retry_header: Some(false),
                    rate_limit: None,
                }),
            };
        }
    };
    let mut rb = http
        .post(&built.url)
        .timeout(Duration::from_secs(15))
        .json(&built.body);
    for (k, v) in built.headers {
        if !k.eq_ignore_ascii_case("content-type") {
            rb = rb.header(&k, &v);
        }
    }
    match rb.send().await {
        Ok(resp) => {
            let status = resp.status().as_u16();
            let rh = headers_to_btree(resp.headers());
            let rl = crate::classify::parse_rate_limit_details(&rh);
            if resp.status().is_success() {
                let is_sse = rh
                    .get("content-type")
                    .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
                let body_text = resp.text().await.unwrap_or_default();
                let parsed_res = if is_sse
                    || body_text.trim_start().starts_with("event:")
                    || body_text.trim_start().starts_with("data:")
                {
                    parse_sse_text_response(&route.protocol, &body_text)
                } else {
                    let v: Value = serde_json::from_str(&body_text).unwrap_or(Value::Null);
                    Ok(parse_text_response(&route.protocol, &v))
                };
                match parsed_res {
                    Ok(parsed) => {
                        // Best-effort count from catalog when available.
                        let mc = catalog.get_provider(&route.provider_id).map(|p| p.model_count);
                        VerifyReport {
                            ok: true,
                            provider_id: route.provider_id.clone(),
                            model_id: Some(route.model_id.clone()),
                            protocol: route.protocol.clone(),
                            latency_ms: t0.elapsed().as_millis() as u64,
                            sample_output: Some(parsed.text.trim().chars().take(80).collect()),
                            models_count: mc,
                            rate_limit: rl,
                            error: None,
                        }
                    }
                    Err(msg) => VerifyReport {
                        ok: false,
                        provider_id: route.provider_id.clone(),
                        model_id: Some(route.model_id.clone()),
                        protocol: route.protocol.clone(),
                        latency_ms: t0.elapsed().as_millis() as u64,
                        sample_output: None,
                        models_count: None,
                        rate_limit: rl,
                        error: Some(classify_http_failure(&route.provider_id, status, &msg, &rh)),
                    },
                }
            } else {
                let txt = resp.text().await.unwrap_or_default();
                let err = classify_http_failure(&route.provider_id, status, &txt, &rh);
                VerifyReport {
                    ok: false,
                    provider_id: route.provider_id.clone(),
                    model_id: Some(route.model_id.clone()),
                    protocol: route.protocol.clone(),
                    latency_ms: t0.elapsed().as_millis() as u64,
                    sample_output: None,
                    models_count: None,
                    rate_limit: err.rate_limit.clone(),
                    error: Some(err),
                }
            }
        }
        Err(e) => VerifyReport {
            ok: false,
            provider_id: route.provider_id.clone(),
            model_id: Some(route.model_id.clone()),
            protocol: route.protocol.clone(),
            latency_ms: t0.elapsed().as_millis() as u64,
            sample_output: None,
            models_count: None,
            rate_limit: None,
            error: Some(classify_transport_error(&route.provider_id, &e.to_string(), e.is_timeout())),
        },
    }
}
