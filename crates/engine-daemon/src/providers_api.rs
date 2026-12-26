//! REST API & multi-protocol execution layer for `engine-providers`:
//! - Full models.dev v2 catalog (341 providers, 11,957 models, voice overlay, ETag/304 refresh)
//! - Multi-account DPAPI Vault v2 (never wipes key on edit, atomic failover, cooldown rotation)
//! - Unlimited custom OpenAI/Anthropic-compatible provider CRUD + live `/v1/models` discovery
//! - Standard OAuth 2.0 PKCE + Redirect Paste + Refresh Lock
//! - Modality-aware provider verification (MT + ASR + TTS)
//! - Model visibility / favorites / recents / variant prefs (OpenCode-style)
//! - Token & USD cost tracking + session/daily budget enforcement
//! - Privacy-mode hard lock & sanitized config export/import

use axum::{
    extract::{Path as AxumPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::IntoResponse,
    Json,
};
use engine_providers::{
    build_text_request, canonical_provider_alias, classify_http_failure, classify_transport_error,
    detected_env_names, discover_remote_models, estimate_cost_usd, evaluate_budget,
    extract_chatgpt_account_id_from_jwt, headers_to_btree, is_chatgpt_codex_base_url,
    is_local_provider_id, is_openai_platform_default, is_raw_github_oauth_token, oauth_presets_for,
    parse_sse_delta, parse_sse_text_response, parse_text_response, pick_variant_for_policy,
    verify_provider_connection, AccountUpsertReq, AuthKind, BudgetAction, BudgetPolicy,
    CatalogModel, ChatMessage, CustomProviderDef, ModelCost, ModelRef, ModelStatus, ModelType,
    OAuthStartReq, ProviderSummary, RouteSpec, SanitizedExport, TextRequestPayload, TokenUsage,
    CHATGPT_CODEX_BASE_URL,
};
use engine_storage::{ModelPrefRow, UsageEventRow};
use futures_util::StreamExt;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::{check_host, is_loopback_url, unix_now, DaemonState, LiveSubtitleLine};
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::Stream;
use std::convert::Infallible;
use tokio_stream::wrappers::BroadcastStream;

/// Sentinel error: the translation config changed mid-request. The live
/// dispatcher treats this as "re-dispatch this line under the new config",
/// never as a model failure (no fail-streak increment).
pub(crate) const CONFIG_CHANGED_ERR: &str = "CONFIG_CHANGED";
/// Sentinel error: a newer dispatch token superseded this attempt.
pub(crate) const SUPERSEDED_ERR: &str = "DISPATCH_SUPERSEDED";

#[derive(Clone, Copy)]
pub(crate) struct StreamCtx<'a> {
    pub utterance_id: u64,
    pub speaker: &'a str,
    pub original: &'a str,
    pub target_lang: &'a str,
    pub source_lang: &'a str,
    pub dispatch_token: Option<u64>,
}

impl DaemonState {
    pub(crate) fn emit_provider_event(&self, kind: &str, payload: Value) {
        let mut obj = match payload {
            Value::Object(m) => m,
            _ => serde_json::Map::new(),
        };
        obj.insert("type".into(), Value::String(kind.to_string()));
        obj.insert("ts".into(), json!(unix_now()));
        let _ = self.provider_events_tx.send(Value::Object(obj));
    }
}

pub(crate) fn base_urls_equal(a: &str, b: &str) -> bool {
    a.trim()
        .trim_end_matches('/')
        .eq_ignore_ascii_case(b.trim().trim_end_matches('/'))
}

fn scrub_custom_provider(mut cp: CustomProviderDef) -> CustomProviderDef {
    cp.extra_headers
        .retain(|k, _| !engine_providers::secret::is_sensitive_header(k));
    cp
}

fn has_sensitive_extra_headers(headers: &BTreeMap<String, String>) -> bool {
    headers
        .keys()
        .any(|k| engine_providers::secret::is_sensitive_header(k))
}

fn custom_provider_model_types(cp: &CustomProviderDef) -> Vec<String> {
    if cp.models.is_empty() {
        vec![if cp.protocol == "transcriptions" {
            "transcription".into()
        } else {
            "chat".into()
        }]
    } else {
        let mut types: Vec<String> = cp.models.iter().map(|m| m.model_type.clone()).collect();
        types.sort();
        types.dedup();
        types
    }
}

pub(crate) async fn api_providers_events(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let rx = st.provider_events_tx.subscribe();
    let stream = tokio_stream::StreamExt::filter_map(BroadcastStream::new(rx), |msg| match msg {
        Ok(val) => serde_json::to_string(&val)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

/// Unified multiplexed SSE endpoint (`/api/stream`) so WebView2 / Chromium never hits
/// the 6-socket HTTP/1.1 keep-alive pool limit across main + overlay windows.
/// Emits named events: `subtitle`, `telemetry`, `progress`, `provider`.
pub(crate) async fn api_stream_mux(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let s_sub = tokio_stream::StreamExt::filter_map(
        BroadcastStream::new(st.tx.subscribe()),
        |msg| match msg {
            Ok(line) => serde_json::to_string(&line)
                .ok()
                .map(|data| Ok(Event::default().event("subtitle").data(data))),
            Err(_) => None,
        },
    )
    .boxed();
    let s_tel = tokio_stream::StreamExt::filter_map(
        BroadcastStream::new(st.telemetry_tx.subscribe()),
        |msg| match msg {
            Ok(tel) => serde_json::to_string(&tel)
                .ok()
                .map(|data| Ok(Event::default().event("telemetry").data(data))),
            Err(_) => None,
        },
    )
    .boxed();
    let s_prog = tokio_stream::StreamExt::filter_map(
        BroadcastStream::new(st.download_tx.subscribe()),
        |msg| match msg {
            Ok(p) => serde_json::to_string(&p)
                .ok()
                .map(|data| Ok(Event::default().event("progress").data(data))),
            Err(_) => None,
        },
    )
    .boxed();
    let s_prov = tokio_stream::StreamExt::filter_map(
        BroadcastStream::new(st.provider_events_tx.subscribe()),
        |msg| match msg {
            Ok(v) => serde_json::to_string(&v)
                .ok()
                .map(|data| Ok(Event::default().event("provider").data(data))),
            Err(_) => None,
        },
    )
    .boxed();
    let merged = futures_util::stream::select_all(vec![s_sub, s_tel, s_prog, s_prov]);
    Ok(Sse::new(merged).keep_alive(KeepAlive::new().interval(Duration::from_secs(12))))
}

// ── Catalog Endpoints ──

#[derive(Deserialize)]
pub(crate) struct CatalogProvidersQuery {
    pub q: Option<String>,
    pub modality: Option<String>,
    pub connected: Option<bool>,
    pub include_subscriptions: Option<bool>,
    #[serde(default)]
    pub include_local: Option<bool>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

pub(crate) async fn sync_connected_providers_live(st: &DaemonState) -> Vec<Value> {
    if st.pipeline_cfg.lock().privacy_mode {
        return Vec::new();
    }
    let connected_ids: Vec<String> = st
        .vault_v2
        .connected_provider_ids()
        .into_iter()
        .filter(|pid| {
            let canon = engine_providers::canonical_provider_alias(pid);
            !engine_providers::is_local_provider_id(&canon)
                && canon != "local-gguf"
                && canon != "deepgram"
                && st.vault_v2.get_custom_provider(&canon).is_none()
        })
        .collect();
    if connected_ids.is_empty() {
        return Vec::new();
    }
    let futs = connected_ids.into_iter().map(|pid| async move {
        let cred = st.vault_v2.get_active_credential(&pid, &[], false);
        let Some(mut cred) = cred else {
            return json!({ "provider_id": pid, "skipped": true, "reason": "no_credential" });
        };
        let mut base = cred
            .base_url
            .clone()
            .or_else(|| st.catalog.get_provider(&pid).and_then(|p| p.default_base_url))
            .unwrap_or_default();
        if base.trim().is_empty() || check_route_allowed(st, &pid, &base).is_err() {
            return json!({ "provider_id": pid, "skipped": true, "reason": "no_url_or_blocked" });
        }
        if cred.auth_kind == AuthKind::Oauth {
            if let Some(Ok(updated)) = refresh_oauth_if_expiring(
                st,
                &pid,
                cred.account_id.as_deref(),
                cred.oauth.as_ref(),
            )
            .await
            {
                cred.api_key = updated.access;
            }
            if let Err(e) = apply_oauth_provider_routing(
                st,
                &pid,
                cred.auth_kind.clone(),
                true,
                &mut cred.api_key,
                &mut base,
                None,
                None,
                &mut cred.extra_headers,
            )
            .await
            {
                return json!({ "provider_id": pid, "ok": false, "error": e });
            }
            if is_chatgpt_codex_base_url(&base) {
                return json!({ "provider_id": pid, "skipped": true, "reason": "codex_oauth_uses_catalog" });
            }
        }
        let auth_mode = cred
            .auth_header_mode
            .clone()
            .unwrap_or_else(|| "bearer".into());
        match tokio::time::timeout(
            std::time::Duration::from_secs(8),
            engine_providers::discover_remote_models(
                &st.http,
                &st.catalog,
                &pid,
                &base,
                &cred.api_key,
                &auth_mode,
                cred.extra_headers,
            ),
        )
        .await
        {
            Ok(Ok(models)) => {
                let count = models.len();
                let (added, deprecated) = st.catalog.merge_live_provider_models(&pid, &models);
                json!({
                    "provider_id": pid,
                    "ok": true,
                    "count": count,
                    "added": added,
                    "deprecated": deprecated,
                })
            }
            Ok(Err(e)) => json!({
                "provider_id": pid,
                "ok": false,
                "error": e.message,
            }),
            Err(_) => json!({
                "provider_id": pid,
                "ok": false,
                "error": "timeout",
            }),
        }
    });
    futures_util::future::join_all(futs).await
}

pub(crate) async fn api_catalog_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let meta = st.catalog.meta();
    let custom_count = st.vault_v2.list_custom_providers().len();
    Json(json!({
        "ok": true,
        "meta": meta,
        "custom_provider_count": custom_count,
        "unavailable_routes": st.unavailable_routes_list(),
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct CatalogRefreshReq {
    #[serde(default)]
    pub force: bool,
}

pub(crate) async fn api_catalog_refresh(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<CatalogRefreshReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let force = body.map(|b| b.force).unwrap_or(true);
    match st.catalog.refresh(&st.http, force).await {
        Ok((changed, meta)) => {
            let live_synced = sync_connected_providers_live(&st).await;
            st.validate_saved_routes_against_catalog();
            let final_meta = st.catalog.meta();
            let live_changed = live_synced.iter().any(|v| {
                v["added"].as_u64().unwrap_or(0) > 0 || v["deprecated"].as_u64().unwrap_or(0) > 0
            });
            if changed || live_changed {
                st.emit_provider_event(
                    "catalog.refreshed",
                    json!({
                        "provider_count": final_meta.provider_count,
                        "model_count": final_meta.model_count,
                    }),
                );
            }
            let _ = meta;
            Json(json!({
                "ok": true,
                "changed": changed || live_changed,
                "meta": final_meta,
                "live_synced": live_synced,
                "unavailable_routes": st.unavailable_routes_list(),
            }))
            .into_response()
        }
        Err(err) => {
            st.validate_saved_routes_against_catalog();
            (
                StatusCode::BAD_GATEWAY,
                Json(json!({
                    "ok": false,
                    "error": err,
                    "meta": st.catalog.meta(),
                    "unavailable_routes": st.unavailable_routes_list(),
                })),
            )
                .into_response()
        }
    }
}

pub(crate) async fn api_catalog_providers(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<CatalogProvidersQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let modality = q.modality.as_deref().and_then(ModelType::from_filter);
    let q_str = q.q.as_deref().unwrap_or("");
    let include_subs = q.include_subscriptions.unwrap_or(false);
    let connected_ids: HashSet<String> = st.vault_v2.connected_provider_ids().into_iter().collect();
    let custom_defs = st.vault_v2.list_custom_providers();
    let mut all: Vec<ProviderSummary> = st.catalog.list_providers(q_str, modality, include_subs);

    // Include custom providers at the front using the exact same summary shape.
    let q_low = q_str.trim().to_ascii_lowercase();
    for cp in custom_defs {
        if !q_low.is_empty()
            && !cp.name.to_ascii_lowercase().contains(&q_low)
            && !cp.id.to_ascii_lowercase().contains(&q_low)
        {
            continue;
        }
        let types: Vec<String> = if cp.models.is_empty() {
            vec![if cp.protocol == "transcriptions" {
                "transcription".into()
            } else {
                "chat".into()
            }]
        } else {
            let mut set: Vec<String> = cp.models.iter().map(|m| m.model_type.clone()).collect();
            set.sort();
            set.dedup();
            set
        };
        if let Some(mt) = modality {
            if !types.iter().any(|t| t == mt.as_str()) {
                continue;
            }
        }
        let cp_is_local = is_loopback_url(&cp.base_url);
        if cp_is_local && !q.include_local.unwrap_or(false) {
            continue;
        }
        all.insert(
            0,
            ProviderSummary {
                id: cp.id,
                name: cp.name,
                env: vec![],
                doc: None,
                default_base_url: Some(cp.base_url),
                primary_protocol: Some(cp.protocol),
                model_types: types,
                model_count: cp.models.len(),
                has_free_models: false,
                is_local: cp_is_local,
                is_custom: true,
                is_subscription: false,
                featured_rank: Some(0),
                auth_modes: vec!["api-key".into()],
                setup_fields: vec![],
            },
        );
    }

    let accounts = st.vault_v2.list_accounts(None);
    let privacy = st.pipeline_cfg.lock().privacy_mode;
    let include_local = q.include_local.unwrap_or(false);
    let items: Vec<Value> = all
        .into_iter()
        .filter(|p| include_local || (!p.is_local && !is_local_provider_id(&p.id)))
        .filter_map(|p| {
            let env_found = if privacy {
                vec![]
            } else {
                detected_env_names(&p.env)
            };
            let prov_accs: Vec<_> = accounts
                .iter()
                .filter(|a| a.provider_id == p.id)
                .cloned()
                .collect();
            let is_conn = connected_ids.contains(&p.id) || !env_found.is_empty() || p.is_local;
            if q.connected == Some(true) && !is_conn {
                return None;
            }
            if q.connected == Some(false) && is_conn {
                return None;
            }
            Some(json!({
                "id": p.id,
                "name": p.name,
                "env": p.env,
                "env_detected": env_found,
                "doc": p.doc,
                "default_base_url": p.default_base_url,
                "primary_protocol": p.primary_protocol,
                "model_types": p.model_types,
                "model_count": p.model_count,
                "has_free_models": p.has_free_models,
                "is_local": p.is_local,
                "is_custom": p.is_custom,
                "is_subscription": p.is_subscription,
                "featured_rank": p.featured_rank,
                "auth_modes": p.auth_modes,
                "setup_fields": p.setup_fields,
                "connected": is_conn,
                "account_count": prov_accs.len(),
                "active_account": prov_accs.iter().find(|a| a.active).cloned(),
            }))
        })
        .collect();
    let total = items.len();
    let offset = q.offset.unwrap_or(0);
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let page: Vec<Value> = items.into_iter().skip(offset).take(limit).collect();
    Json(json!({ "ok": true, "total": total, "providers": page })).into_response()
}

pub(crate) async fn api_catalog_provider_detail(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let canon = canonical_provider_alias(&id);
    let privacy = st.pipeline_cfg.lock().privacy_mode;
    if let Some(cp) = st.vault_v2.get_custom_provider(&canon) {
        let accs = st.vault_v2.list_accounts(Some(&canon));
        let cp = scrub_custom_provider(cp);
        let model_types = custom_provider_model_types(&cp);
        let is_local = is_loopback_url(&cp.base_url);
        let model_count = cp.models.len();
        return Json(json!({
            "ok": true,
            "provider": {
                "id": cp.id,
                "name": cp.name,
                "env": Vec::<String>::new(),
                "env_detected": Vec::<String>::new(),
                "doc": Value::Null,
                "default_base_url": cp.base_url,
                "primary_protocol": cp.protocol,
                "model_types": model_types,
                "model_count": model_count,
                "is_local": is_local,
                "is_custom": true,
                "auth_modes": vec!["api-key"],
                "setup_fields": Vec::<Value>::new(),
            },
            "accounts": accs,
            "custom": cp,
        }))
        .into_response();
    }
    let Some(p) = st.catalog.get_provider(&canon) else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("Provider '{canon}' not found") })),
        )
            .into_response();
    };
    let summary = ProviderSummary::from(&p);
    let env_found = if privacy {
        vec![]
    } else {
        detected_env_names(&p.env)
    };
    let accs = st.vault_v2.list_accounts(Some(&canon));
    Json(json!({
        "ok": true,
        "provider": summary,
        "env_detected": env_found,
        "accounts": accs,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct CatalogModelsQuery {
    pub q: Option<String>,
    #[serde(rename = "type")]
    pub model_type: Option<String>,
    pub free: Option<bool>,
    pub include_deprecated: Option<bool>,
    pub connected_only: Option<bool>,
    pub voice_default_only: Option<bool>,
    #[serde(default)]
    pub include_local: Option<bool>,
    pub limit: Option<usize>,
    pub offset: Option<usize>,
}

fn custom_models_as_catalog(st: &DaemonState, pid: Option<&str>) -> Vec<CatalogModel> {
    let mut out = Vec::new();
    for cp in st.vault_v2.list_custom_providers() {
        if let Some(filter) = pid {
            if cp.id != filter {
                continue;
            }
        }
        for cm in cp.models {
            let mt = ModelType::from_filter(&cm.model_type).unwrap_or(ModelType::Chat);
            out.push(CatalogModel {
                id: cm.id.clone(),
                provider_id: cp.id.clone(),
                canonical_id: None,
                model_type: mt,
                name: cm.name.unwrap_or(cm.id),
                description: Some(format!("Custom ({})", cp.name)),
                family: None,
                release_date: String::new(),
                status: ModelStatus::Active,
                input_modalities: vec!["text".into()],
                output_modalities: vec!["text".into()],
                tools_supported: true,
                temperature: cm.temperature.or(Some(true)),
                reasoning: Default::default(),
                service_tiers: vec![],
                limit: engine_providers::ModelLimits {
                    context: cm.context_limit.unwrap_or(0),
                    input: None,
                    output: cm.output_limit.unwrap_or(0),
                },
                cost: ModelCost {
                    input: cm.input_cost_per_million.unwrap_or(0.0),
                    output: cm.output_cost_per_million.unwrap_or(0.0),
                    ..Default::default()
                },
                apis: vec![engine_providers::ApiEndpoint {
                    protocol: cp.protocol.clone(),
                    base_url: Some(cp.base_url.clone()),
                    ..Default::default()
                }],
                recommended_api: Some(cp.protocol.clone()),
                variants: vec![],
                default_variant: None,
                speeds: vec![],
                is_custom: true,
            });
        }
    }
    out
}

pub(crate) async fn api_catalog_provider_models(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Query(q): Query<CatalogModelsQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let canon = canonical_provider_alias(&id);
    let mt = q.model_type.as_deref().and_then(ModelType::from_filter);
    let query_str = q.q.as_deref().unwrap_or("");
    let free = q.free.unwrap_or(false);
    let inc_dep = q.include_deprecated.unwrap_or(false);
    let voice_only = q.voice_default_only.unwrap_or(false);
    let limit = q.limit.unwrap_or(120).clamp(1, 1000);
    let offset = q.offset.unwrap_or(0);

    if st.vault_v2.get_custom_provider(&canon).is_some() {
        let ql = query_str.trim().to_ascii_lowercase();
        let mut models: Vec<CatalogModel> = custom_models_as_catalog(&st, Some(&canon))
            .into_iter()
            .filter(|m| mt.is_none_or(|t| m.model_type == t))
            .filter(|m| !free || m.is_free())
            .filter(|m| {
                ql.is_empty()
                    || m.id.to_ascii_lowercase().contains(&ql)
                    || m.name.to_ascii_lowercase().contains(&ql)
            })
            .collect();
        let total = models.len();
        models = models.into_iter().skip(offset).take(limit).collect();
        return Json(json!({ "ok": true, "total": total, "models": models })).into_response();
    }

    let (total, models) = st.catalog.search_models(
        Some(&canon),
        query_str,
        mt,
        free,
        inc_dep,
        voice_only,
        limit,
        offset,
    );
    Json(json!({ "ok": true, "total": total, "models": models })).into_response()
}

pub(crate) async fn api_catalog_models_search(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<CatalogModelsQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let mt = q.model_type.as_deref().and_then(ModelType::from_filter);
    let query_str = q.q.as_deref().unwrap_or("");
    let free = q.free.unwrap_or(false);
    let inc_dep = q.include_deprecated.unwrap_or(false);
    let voice_only = q.voice_default_only.unwrap_or(q.model_type.is_none());
    let limit = q.limit.unwrap_or(80).clamp(1, 300);
    let offset = q.offset.unwrap_or(0);
    let include_local = q.include_local.unwrap_or(false);
    let connected_only = q.connected_only == Some(true);
    let privacy = st.pipeline_cfg.lock().privacy_mode;

    let custom_defs = st.vault_v2.list_custom_providers();
    let local_custom_ids: HashSet<String> = custom_defs
        .iter()
        .filter(|cp| is_loopback_url(&cp.base_url))
        .map(|cp| cp.id.clone())
        .collect();
    let conn_ids: HashSet<String> = st.vault_v2.connected_provider_ids().into_iter().collect();

    let mut customs = custom_models_as_catalog(&st, None);
    if !include_local {
        customs.retain(|m| !local_custom_ids.contains(&m.provider_id));
    }
    let q_tokens: Vec<String> = query_str
        .trim()
        .to_ascii_lowercase()
        .split_whitespace()
        .map(String::from)
        .collect();
    let custom_provider_name = |pid: &str| -> String {
        custom_defs
            .iter()
            .find(|cp| cp.id == pid)
            .map(|cp| cp.name.clone())
            .unwrap_or_default()
    };
    customs.retain(|m| {
        if let Some(t) = mt {
            if m.model_type != t {
                return false;
            }
        } else if voice_only && !m.model_type.is_voice_or_live_default() {
            return false;
        }
        if free && !m.is_free() {
            return false;
        }
        if !q_tokens.is_empty() {
            let hay = format!(
                "{} {} {} {}",
                m.id,
                m.name,
                m.provider_id,
                custom_provider_name(&m.provider_id)
            )
            .to_ascii_lowercase();
            if !q_tokens.iter().all(|t| hay.contains(t)) {
                return false;
            }
        }
        // Custom models always pass connected_only (and are exempt from privacy blocks).
        true
    });
    let custom_matching = customs.len();

    let catalog_filter = |_m: &CatalogModel, p: &engine_providers::CatalogProvider| -> bool {
        if !include_local && (is_local_provider_id(&p.id) || p.is_local) {
            return false;
        }
        if connected_only {
            if is_local_provider_id(&p.id) || p.is_local {
                return true;
            }
            if privacy {
                return false;
            }
            if conn_ids.contains(&p.id) {
                return true;
            }
            return !detected_env_names(&p.env).is_empty();
        }
        true
    };

    let custom_take = customs.len().saturating_sub(offset).min(limit);
    let cat_offset = offset.saturating_sub(customs.len());
    let cat_limit = limit.saturating_sub(custom_take);
    let (catalog_total, cat_page) = if cat_limit > 0 {
        st.catalog.search_models_filtered(
            None,
            query_str,
            mt,
            free,
            inc_dep,
            voice_only,
            cat_limit,
            cat_offset,
            &catalog_filter,
        )
    } else {
        let (total, _) = st.catalog.search_models_filtered(
            None,
            query_str,
            mt,
            free,
            inc_dep,
            voice_only,
            1,
            0,
            &catalog_filter,
        );
        (total, Vec::new())
    };

    let mut page: Vec<CatalogModel> = customs.into_iter().skip(offset).take(custom_take).collect();
    page.extend(cat_page);
    let total = catalog_total + custom_matching;
    Json(json!({ "ok": true, "total": total, "models": page })).into_response()
}

// ── Multi-Account Vault v2 Endpoints ──

#[derive(Deserialize)]
pub(crate) struct VaultV2Query {
    pub provider_id: Option<String>,
}

pub(crate) async fn api_vault_v2_list(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<VaultV2Query>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let accounts = st.vault_v2.list_accounts(q.provider_id.as_deref());
    Json(json!({ "ok": true, "accounts": accounts })).into_response()
}

pub(crate) async fn api_vault_v2_upsert(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AccountUpsertReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.vault_v2.upsert_account(req) {
        Ok(acc) => {
            st.emit_provider_event(
                "credential.updated",
                json!({ "provider_id": acc.provider_id, "account_id": acc.id }),
            );
            crate::pipeline::reconcile_pending_translations(st.clone());
            Json(json!({ "ok": true, "account": acc })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": engine_providers::redact_text(&e) })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_vault_v2_patch(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(mut req): Json<AccountUpsertReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    req.id = Some(id);
    match st.vault_v2.upsert_account(req) {
        Ok(acc) => {
            st.emit_provider_event(
                "credential.updated",
                json!({ "provider_id": acc.provider_id, "account_id": acc.id }),
            );
            crate::pipeline::reconcile_pending_translations(st.clone());
            Json(json!({ "ok": true, "account": acc })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": engine_providers::redact_text(&e) })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_vault_v2_delete(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.vault_v2.remove_account(&id) {
        Ok((removed, replacement)) => {
            st.emit_provider_event(
                "credential.updated",
                json!({ "account_id": id, "removed": removed, "replacement_id": replacement }),
            );
            Json(json!({ "ok": true, "removed": removed, "replacement_id": replacement }))
                .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_vault_v2_activate(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.vault_v2.activate_account(&id) {
        Ok(acc) => {
            st.emit_provider_event(
                "credential.switched",
                json!({ "provider_id": acc.provider_id, "account_id": acc.id }),
            );
            crate::pipeline::reconcile_pending_translations(st.clone());
            Json(json!({ "ok": true, "account": acc })).into_response()
        }
        Err(e) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

// ── Custom Providers CRUD ──

pub(crate) async fn api_custom_providers_list(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let providers: Vec<CustomProviderDef> = st
        .vault_v2
        .list_custom_providers()
        .into_iter()
        .map(scrub_custom_provider)
        .collect();
    Json(json!({ "ok": true, "providers": providers })).into_response()
}

pub(crate) async fn api_custom_provider_create(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(def): Json<CustomProviderDef>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if engine_providers::is_ssrf_blocked_url(&def.base_url) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "ssrf_blocked: Blocked unsafe base_url" })),
        )
            .into_response();
    }
    match st.vault_v2.upsert_custom_provider(def) {
        Ok(saved) => {
            st.emit_provider_event("provider.health", json!({ "custom_added": saved.id }));
            let provider = scrub_custom_provider(saved);
            Json(json!({ "ok": true, "provider": provider })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_custom_provider_update(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(mut def): Json<CustomProviderDef>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if engine_providers::is_ssrf_blocked_url(&def.base_url) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "ssrf_blocked: Blocked unsafe base_url" })),
        )
            .into_response();
    }
    def.id = id;
    match st.vault_v2.upsert_custom_provider(def) {
        Ok(saved) => {
            let provider = scrub_custom_provider(saved);
            Json(json!({ "ok": true, "provider": provider })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_custom_provider_delete(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.vault_v2.remove_custom_provider(&id) {
        Ok(removed) => Json(json!({ "ok": true, "removed": removed })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

// ── Live Test & Model Discovery ──

fn has_header_ci(headers: &BTreeMap<String, String>, name: &str) -> bool {
    headers.keys().any(|k| k.eq_ignore_ascii_case(name))
}

fn local_openai_route_spec(
    pid: &str,
    model_id: String,
    base_url: String,
    auth_header_mode: Option<String>,
    extra_headers: BTreeMap<String, String>,
    variant: Option<String>,
) -> RouteSpec {
    RouteSpec {
        provider_id: pid.to_string(),
        model_id,
        protocol: "chat-completions".into(),
        base_url,
        path: None,
        compat: Default::default(),
        temperature_allowed: true,
        reasoning: Default::default(),
        variant,
        service_tier: None,
        auth_header_mode: auth_header_mode.unwrap_or_else(|| {
            if pid == "local-gguf" {
                "none".into()
            } else {
                "bearer".into()
            }
        }),
        extra_headers,
        extra_body: Default::default(),
        unresolved_vars: vec![],
    }
}

/// Normalize OAuth inference routing for providers whose OAuth token cannot be sent
/// verbatim to the standard public API endpoint:
/// - `openai` / `openai-codex` / `openai-chatgpt` OAuth -> `chatgpt.com/backend-api/codex`
///   with `responses` protocol, `chatgpt-account-id` JWT claim, and `originator`.
/// - `github-copilot` OAuth (`ghu_` / `gho_`) -> short-lived `copilot_internal/v2/token`
///   session token (and returned `endpoints.api` base URL).
async fn apply_oauth_provider_routing(
    st: &DaemonState,
    pid: &str,
    auth_kind: AuthKind,
    allow_auto_base_redirect: bool,
    api_key: &mut String,
    base_url: &mut String,
    protocol: Option<&mut String>,
    path: Option<&mut Option<String>>,
    extra_headers: &mut BTreeMap<String, String>,
) -> Result<(), String> {
    if auth_kind != AuthKind::Oauth || api_key.trim().is_empty() {
        return Ok(());
    }
    if matches!(pid, "openai" | "openai-codex" | "openai-chatgpt") {
        if allow_auto_base_redirect && is_openai_platform_default(Some(base_url.as_str())) {
            *base_url = CHATGPT_CODEX_BASE_URL.to_string();
        }
        if is_chatgpt_codex_base_url(base_url) {
            if let Some(p) = protocol {
                *p = "responses".to_string();
            }
            if let Some(pth) = path {
                *pth = None;
            }
            if !has_header_ci(extra_headers, "chatgpt-account-id") {
                if let Some(acct_id) = extract_chatgpt_account_id_from_jwt(api_key) {
                    extra_headers.insert("chatgpt-account-id".into(), acct_id);
                }
            }
            if !has_header_ci(extra_headers, "originator") {
                extra_headers.insert("originator".into(), "opencode".into());
            }
        }
    } else if pid == "github-copilot" && is_raw_github_oauth_token(api_key) {
        let session = st
            .oauth
            .resolve_copilot_session_token(&st.http, api_key)
            .await?;
        *api_key = session.token;
        if allow_auto_base_redirect {
            if let Some(api_base) = session.api_base_url {
                *base_url = api_base;
            }
        }
        if !has_header_ci(extra_headers, "Editor-Version") {
            extra_headers.insert("Editor-Version".into(), "opencode/1.0".into());
        }
        if !has_header_ci(extra_headers, "X-GitHub-Api-Version") {
            extra_headers.insert("X-GitHub-Api-Version".into(), "2026-08-01".into());
        }
        if !has_header_ci(extra_headers, "Openai-Intent") {
            extra_headers.insert("Openai-Intent".into(), "conversation-edits".into());
        }
    }
    Ok(())
}

async fn refresh_oauth_if_expiring(
    st: &DaemonState,
    pid: &str,
    account_id: Option<&str>,
    oauth: Option<&engine_providers::OAuthTokenData>,
) -> Option<Result<engine_providers::OAuthTokenData, String>> {
    let (aid, tok) = (account_id?, oauth?);
    let now_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    if tok.expires_at_ms == 0 || tok.expires_at_ms > now_ms.saturating_add(5 * 60 * 1000) {
        return None;
    }
    let preset = engine_providers::oauth_presets::oauth_presets_full_for(pid)
        .into_iter()
        .find(|p| p.info.token_url.is_some())?;
    let token_url = preset.info.token_url.unwrap_or_default();
    let client_id = preset.client_id.unwrap_or_default();
    Some(
        st.oauth
            .refresh_if_needed(&st.vault_v2, &st.http, aid, &token_url, &client_id)
            .await,
    )
}

#[derive(Deserialize)]
pub(crate) struct ProviderTestReq {
    pub provider_id: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub model_type: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub auth_header_mode: Option<String>,
    #[serde(default)]
    pub setup_vars: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub extra_headers: Option<BTreeMap<String, String>>,
}

pub(crate) async fn api_provider_test(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<ProviderTestReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let pid = canonical_provider_alias(&req.provider_id);
    let custom_def = st.vault_v2.get_custom_provider(&pid);
    let prov_env = st
        .catalog
        .get_provider(&pid)
        .map(|p| p.env)
        .unwrap_or_default();
    let explicit_account = match req
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(aid) => match st.vault_v2.get_account_credential(aid) {
            Some(cred) => {
                if canonical_provider_alias(&cred.provider_id) != pid {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "ok": false,
                            "error": format!("Account '{aid}' belongs to provider '{}', not '{pid}'", cred.provider_id)
                        })),
                    )
                        .into_response();
                }
                Some(cred)
            }
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": format!("Account '{aid}' not found") })),
                )
                    .into_response();
            }
        },
        None => None,
    };
    let stored =
        explicit_account.or_else(|| st.vault_v2.get_active_credential(&pid, &prov_env, true));
    let explicit_key = req
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let override_base = req
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());

    // Never send stored credentials or sensitive saved headers to a caller-supplied
    // different base_url. An explicit API key replaces only the stored key; it does
    // not replace encrypted extra headers, so it must not bypass this check.
    let stored_has_sensitive_headers = stored
        .as_ref()
        .is_some_and(|c| has_sensitive_extra_headers(&c.extra_headers))
        || custom_def
            .as_ref()
            .is_some_and(|c| has_sensitive_extra_headers(&c.extra_headers));
    let stored_has_secret = stored.as_ref().is_some_and(|c| {
        !c.api_key.trim().is_empty()
            || c.oauth.is_some()
            || has_sensitive_extra_headers(&c.extra_headers)
    }) || custom_def
        .as_ref()
        .is_some_and(|c| has_sensitive_extra_headers(&c.extra_headers));
    if let Some(override_url) = override_base {
        let expected = custom_def
            .as_ref()
            .map(|c| c.base_url.clone())
            .or_else(|| stored.as_ref().and_then(|c| c.base_url.clone()))
            .or_else(|| {
                st.catalog
                    .get_provider(&pid)
                    .and_then(|p| p.default_base_url)
            });
        let matches_saved_base = expected
            .as_deref()
            .is_some_and(|saved| base_urls_equal(override_url, saved));
        if !matches_saved_base && stored_has_sensitive_headers {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": "Refusing to send stored secret headers to a different base_url; remove or replace them first." })),
            )
                .into_response();
        }
        if !matches_saved_base && explicit_key.is_none() && stored_has_secret {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": "Refusing to send stored credentials to a different base_url; enter api_key explicitly." })),
            )
                .into_response();
        }
    }

    let mut api_key = explicit_key
        .map(String::from)
        .or_else(|| stored.as_ref().map(|c| c.api_key.clone()))
        .unwrap_or_default();
    let mut auth_kind = if explicit_key.is_some() {
        AuthKind::ApiKey
    } else {
        stored.as_ref().map(|s| s.auth_kind.clone()).unwrap_or(AuthKind::ApiKey)
    };
    if explicit_key.is_none() && auth_kind == AuthKind::Oauth {
        if let Some(res) = refresh_oauth_if_expiring(
            &st,
            &pid,
            stored.as_ref().and_then(|s| s.account_id.as_deref()),
            stored.as_ref().and_then(|s| s.oauth.as_ref()),
        )
        .await
        {
            match res {
                Ok(updated) => {
                    api_key = updated.access;
                }
                Err(e) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "ok": false, "error": format!("OAuth refresh failed: {}", engine_providers::redact_text(&e)) })),
                    )
                        .into_response();
                }
            }
        }
    }
    let mut setup_vars = stored
        .as_ref()
        .map(|c| c.setup_vars.clone())
        .unwrap_or_default();
    if let Some(sv) = req.setup_vars {
        for (k, v) in sv {
            if !v.trim().is_empty() {
                setup_vars.insert(k, v);
            }
        }
    }
    let mut extra_headers = custom_def
        .as_ref()
        .map(|c| c.extra_headers.clone())
        .unwrap_or_default();
    if let Some(s) = &stored {
        extra_headers.extend(s.extra_headers.clone());
    }
    if let Some(eh) = req.extra_headers {
        extra_headers.extend(eh);
    }

    let mt = req
        .model_type
        .as_deref()
        .and_then(ModelType::from_filter)
        .or_else(|| {
            matches!(pid.as_str(), "deepgram" | "soniox" | "assemblyai")
                .then_some(ModelType::Transcription)
        })
        .or_else(|| matches!(pid.as_str(), "cartesia" | "elevenlabs").then_some(ModelType::Speech))
        .unwrap_or(ModelType::Chat);

    let mut model_id = req
        .model_id
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            stored.as_ref().and_then(|s| match mt {
                ModelType::Transcription => s.default_models.asr.clone(),
                ModelType::Speech => s.default_models.speech.clone(),
                _ => s.default_models.translation.clone(),
            })
        })
        .or_else(|| {
            custom_def
                .as_ref()
                .and_then(|c| c.models.first().map(|m| m.id.clone()))
        })
        .or_else(|| st.catalog.default_model_for(&pid, mt))
        .unwrap_or_default();

    let mut local_gguf_live_url: Option<String> = None;
    if pid == "local-gguf" && override_base.is_none() {
        match crate::ensure_local_gguf_ready_and_loaded(&st, &model_id).await {
            Ok((live_url, clean_id, _, _)) => {
                local_gguf_live_url = Some(live_url);
                model_id = clean_id;
            }
            Err(e) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": e })),
                )
                    .into_response();
            }
        }
    }

    let mut route = if let Some(cp) = custom_def {
        RouteSpec {
            provider_id: cp.id,
            model_id,
            protocol: cp.protocol,
            base_url: override_base.unwrap_or(&cp.base_url).to_string(),
            path: None,
            compat: Default::default(),
            temperature_allowed: true,
            reasoning: Default::default(),
            variant: None,
            service_tier: None,
            auth_header_mode: req.auth_header_mode.unwrap_or(cp.auth_header_mode),
            extra_headers,
            extra_body: cp.extra_body.clone(),
            unresolved_vars: vec![],
        }
    } else if pid == "local-gguf" {
        let base = override_base
            .map(String::from)
            .or(local_gguf_live_url)
            .unwrap_or_else(|| crate::default_base_url("local-gguf").to_string());
        local_openai_route_spec(
            &pid,
            model_id,
            base,
            req.auth_header_mode.clone(),
            extra_headers,
            None,
        )
    } else {
        match st.catalog.resolve_route(
            &pid,
            &model_id,
            &[
                "chat-completions",
                "messages",
                "responses",
                "generate-content",
                "cohere-chat",
                "converse",
                "transcriptions",
                "realtime",
                "speech",
            ],
            override_base,
            req.auth_header_mode
                .as_deref()
                .or_else(|| stored.as_ref().and_then(|s| s.auth_header_mode.as_deref())),
            &setup_vars,
            extra_headers.clone(),
            None,
            None,
        ) {
            Ok(r) => r,
            Err(_) if matches!(pid.as_str(), "lmstudio" | "ollama" | "openai-compatible") => {
                let base = override_base
                    .map(String::from)
                    .or_else(|| stored.as_ref().and_then(|s| s.base_url.clone()))
                    .or_else(|| {
                        st.vault
                            .get_provider(&pid)
                            .ok()
                            .flatten()
                            .and_then(|c| c.base_url)
                    })
                    .unwrap_or_else(|| crate::default_base_url(&pid).to_string());
                local_openai_route_spec(
                    &pid,
                    model_id,
                    base,
                    req.auth_header_mode.clone(),
                    extra_headers,
                    None,
                )
            }
            Err(e) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": e })),
                )
                    .into_response();
            }
        }
    };

    if explicit_key.is_some() {
        auth_kind = AuthKind::ApiKey;
    }
    if let Err(e) = apply_oauth_provider_routing(
        &st,
        &pid,
        auth_kind,
        override_base.is_none(),
        &mut api_key,
        &mut route.base_url,
        Some(&mut route.protocol),
        Some(&mut route.path),
        &mut route.extra_headers,
    )
    .await
    {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response();
    }

    let client = if is_loopback_url(&route.base_url) {
        &st.local_http
    } else {
        &st.http
    };
    let report =
        verify_provider_connection(client, &st.catalog, &route, &api_key, &setup_vars, mt).await;
    // Persist health snapshot only when testing saved credentials (validated account).
    if explicit_key.is_none() {
        if let Some(aid) = stored.as_ref().and_then(|s| s.account_id.as_deref()) {
            st.vault_v2.record_account_health(
                aid,
                report.ok,
                Some(report.latency_ms),
                report.error.as_ref().map(|e| e.kind),
                report.error.as_ref().map(|e| e.message.as_str()),
                report.rate_limit.clone(),
                None,
            );
            st.emit_provider_event("provider.health", json!({ "provider_id": pid, "account_id": aid, "ok": report.ok, "latency_ms": report.latency_ms }));
        }
    }
    if report.error.as_ref().is_some_and(|e| {
        e.code.as_deref() == Some("ssrf_blocked")
            || e.kind == engine_providers::ErrorKind::InvalidRequest
    }) {
        return (StatusCode::BAD_REQUEST, Json(report)).into_response();
    }
    Json(report).into_response()
}

#[derive(Deserialize)]
pub(crate) struct DiscoverModelsReq {
    pub provider_id: String,
    #[serde(default)]
    pub account_id: Option<String>,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub auth_header_mode: Option<String>,
    #[serde(default)]
    pub extra_headers: Option<BTreeMap<String, String>>,
}

pub(crate) async fn api_provider_discover_models(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<DiscoverModelsReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let pid = canonical_provider_alias(&req.provider_id);
    let custom = st.vault_v2.get_custom_provider(&pid);
    let env_keys = st
        .catalog
        .get_provider(&pid)
        .map(|p| p.env)
        .unwrap_or_default();
    let explicit_account = match req
        .account_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(aid) => match st.vault_v2.get_account_credential(aid) {
            Some(cred) => {
                if canonical_provider_alias(&cred.provider_id) != pid {
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({
                            "ok": false,
                            "error": format!("Account '{aid}' belongs to provider '{}', not '{pid}'", cred.provider_id)
                        })),
                    )
                        .into_response();
                }
                Some(cred)
            }
            None => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": format!("Account '{aid}' not found") })),
                )
                    .into_response();
            }
        },
        None => None,
    };
    let stored =
        explicit_account.or_else(|| st.vault_v2.get_active_credential(&pid, &env_keys, true));
    let explicit_base = req
        .base_url
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let explicit_key = req
        .api_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    // An explicit key does not replace saved extra headers. Reject a host override
    // whenever encrypted sensitive headers would otherwise be forwarded there.
    let stored_has_sensitive_headers = stored
        .as_ref()
        .is_some_and(|c| has_sensitive_extra_headers(&c.extra_headers))
        || custom
            .as_ref()
            .is_some_and(|c| has_sensitive_extra_headers(&c.extra_headers));
    let stored_has_secret = stored.as_ref().is_some_and(|c| {
        !c.api_key.trim().is_empty()
            || c.oauth.is_some()
            || has_sensitive_extra_headers(&c.extra_headers)
    }) || custom
        .as_ref()
        .is_some_and(|c| has_sensitive_extra_headers(&c.extra_headers));
    if let Some(override_url) = explicit_base {
        let expected = custom
            .as_ref()
            .map(|c| c.base_url.clone())
            .or_else(|| stored.as_ref().and_then(|s| s.base_url.clone()))
            .or_else(|| {
                st.catalog
                    .get_provider(&pid)
                    .and_then(|p| p.default_base_url)
            });
        let matches_saved_base = expected
            .as_deref()
            .is_some_and(|saved| base_urls_equal(override_url, saved));
        if !matches_saved_base && stored_has_sensitive_headers {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": "Refusing to send stored secret headers to a different base_url; remove or replace them first." })),
            )
                .into_response();
        }
        if !matches_saved_base && explicit_key.is_none() && stored_has_secret {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": "base_url override does not match the saved account" })),
            )
                .into_response();
        }
    }
    let base_url = explicit_base
        .map(String::from)
        .or_else(|| custom.as_ref().map(|c| c.base_url.clone()))
        .or_else(|| stored.as_ref().and_then(|s| s.base_url.clone()))
        .or_else(|| {
            st.catalog
                .get_provider(&pid)
                .and_then(|p| p.default_base_url)
        });
    let Some(base_url) = base_url else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "base_url required" })),
        )
            .into_response();
    };
    let mut base_url = base_url;
    let mut api_key = explicit_key
        .map(String::from)
        .or_else(|| stored.as_ref().map(|s| s.api_key.clone()))
        .unwrap_or_default();
    let mode = req
        .auth_header_mode
        .or_else(|| stored.as_ref().and_then(|s| s.auth_header_mode.clone()))
        .or_else(|| custom.as_ref().map(|c| c.auth_header_mode.clone()))
        .unwrap_or_else(|| "bearer".into());
    let mut extra = custom
        .as_ref()
        .map(|c| c.extra_headers.clone())
        .unwrap_or_default();
    if let Some(s) = stored.as_ref() {
        extra.extend(s.extra_headers.clone());
    }
    if let Some(eh) = req.extra_headers {
        extra.extend(eh);
    }
    let auth_kind = if explicit_key.is_some() {
        AuthKind::ApiKey
    } else {
        stored.as_ref().map(|s| s.auth_kind.clone()).unwrap_or(AuthKind::ApiKey)
    };
    if explicit_key.is_none() && auth_kind == AuthKind::Oauth {
        if let Some(res) = refresh_oauth_if_expiring(
            &st,
            &pid,
            stored.as_ref().and_then(|s| s.account_id.as_deref()),
            stored.as_ref().and_then(|s| s.oauth.as_ref()),
        )
        .await
        {
            match res {
                Ok(updated) => api_key = updated.access,
                Err(e) => {
                    return (
                        StatusCode::BAD_GATEWAY,
                        Json(json!({ "ok": false, "error": format!("OAuth refresh failed: {}", engine_providers::redact_text(&e)) })),
                    )
                        .into_response();
                }
            }
        }
    }
    if let Err(e) = apply_oauth_provider_routing(
        &st,
        &pid,
        auth_kind,
        explicit_base.is_none(),
        &mut api_key,
        &mut base_url,
        None,
        None,
        &mut extra,
    )
    .await
    {
        return (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response();
    }
    let client = if is_loopback_url(&base_url) {
        &st.local_http
    } else {
        &st.http
    };
    match discover_remote_models(client, &st.catalog, &pid, &base_url, &api_key, &mode, extra).await
    {
        Ok(models) => {
            Json(json!({ "ok": true, "count": models.len(), "models": models })).into_response()
        }
        Err(err) => {
            let is_invalid = matches!(err.kind, engine_providers::ErrorKind::InvalidRequest)
                || err.code.as_deref() == Some("ssrf_blocked");
            let status = if is_invalid {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::BAD_GATEWAY
            };
            (status, Json(json!({ "ok": false, "error": err }))).into_response()
        }
    }
}

// ── OAuth Endpoints ──

#[derive(Deserialize)]
pub(crate) struct OAuthPresetsQuery {
    pub provider_id: String,
}

pub(crate) async fn api_oauth_presets(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<OAuthPresetsQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(json!({ "ok": true, "presets": oauth_presets_for(&q.provider_id) })).into_response()
}

pub(crate) async fn api_oauth_start(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<OAuthStartReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st
        .oauth
        .start(st.vault_v2.clone(), st.http.clone(), req)
        .await
    {
        Ok(status) => Json(json!({ "ok": true, "status": status })).into_response(),
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_oauth_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(attempt): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.oauth.status(&attempt) {
        Some(s) => {
            // The loopback callback / device poller finishes inside the engine task,
            // so announce completion here as well (paste flow announces it directly).
            if s.state == "complete" {
                st.emit_provider_event(
                    "credential.updated",
                    json!({ "provider_id": s.provider_id, "account_id": s.account_id }),
                );
            }
            Json(json!({ "ok": true, "status": s })).into_response()
        }
        None => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "Attempt not found" })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct OAuthPasteReq {
    pub attempt_id: String,
    pub redirect_url: String,
}

pub(crate) async fn api_oauth_paste(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<OAuthPasteReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st
        .oauth
        .submit_redirect_paste(&st.vault_v2, &st.http, &req.attempt_id, &req.redirect_url)
        .await
    {
        Ok(s) => {
            if s.state == "complete" {
                st.emit_provider_event(
                    "credential.updated",
                    json!({ "provider_id": s.provider_id, "account_id": s.account_id }),
                );
            }
            Json(json!({ "ok": true, "status": s })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_oauth_cancel(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(attempt): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let ok = st.oauth.cancel(&attempt);
    Json(json!({ "ok": ok })).into_response()
}

// ── Sanitized Config Export / Import ──

pub(crate) async fn api_providers_export(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(st.vault_v2.export_sanitized()).into_response()
}

pub(crate) async fn api_providers_import(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(cfg): Json<SanitizedExport>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.vault_v2.import_sanitized(cfg) {
        Ok(count) => {
            Json(json!({ "ok": true, "imported_custom_providers": count })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

// ── Model Prefs (Favorites / Recents / Show-Hide Visibility / Default Variants) ──

pub(crate) async fn api_model_prefs_get(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let prefs = st.store.lock().list_model_prefs().unwrap_or_default();
    Json(json!({ "ok": true, "prefs": prefs })).into_response()
}

pub(crate) async fn api_model_prefs_put(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(row): Json<ModelPrefRow>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.store.lock().upsert_model_pref(&row) {
        Ok(()) => Json(json!({ "ok": true, "pref": row })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

#[derive(Deserialize)]
pub(crate) struct BulkPrefsReq {
    pub prefs: Vec<ModelPrefRow>,
}

pub(crate) async fn api_model_prefs_bulk(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<BulkPrefsReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let store = st.store.lock();
    let mut updated = 0usize;
    let mut errors: Vec<String> = Vec::new();
    for p in &req.prefs {
        match store.upsert_model_pref(p) {
            Ok(()) => updated += 1,
            Err(e) => errors.push(e.to_string()),
        }
    }
    if !errors.is_empty() {
        return (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({
                "ok": false,
                "updated": updated,
                "failed": req.prefs.len().saturating_sub(updated),
                "error": errors.join("; "),
            })),
        )
            .into_response();
    }
    Json(json!({ "ok": true, "updated": updated })).into_response()
}

// ── Usage & Cost Telemetry Endpoints ──

#[derive(Deserialize)]
pub(crate) struct UsageQuery {
    pub session_id: Option<i64>,
    pub range: Option<String>,
    pub limit: Option<usize>,
}

fn range_since_epoch(range: Option<&str>) -> f64 {
    let now = unix_now();
    match range.unwrap_or("today") {
        "all" => 0.0,
        "30d" => (now - 30.0 * 86_400.0).max(0.0),
        "7d" => (now - 7.0 * 86_400.0).max(0.0),
        _ => {
            // Start of UTC day.
            let secs = now as u64;
            (secs - (secs % 86_400)) as f64
        }
    }
}

pub(crate) async fn api_usage_summary(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<UsageQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let since = range_since_epoch(q.range.as_deref());
    let summary = st
        .store
        .lock()
        .usage_summary(since, q.session_id)
        .unwrap_or_default();
    let cfg = st.pipeline_cfg.lock().clone();
    let daily_usd = st
        .store
        .lock()
        .usage_total_cost(range_since_epoch(Some("today")), None)
        .unwrap_or(0.0);
    let active_sid = q.session_id.or_else(|| st.capture.lock().active_session_id);
    let session_usd = active_sid
        .and_then(|sid| st.store.lock().usage_total_cost(0.0, Some(sid)).ok())
        .unwrap_or(0.0);
    let budget = evaluate_budget(
        &BudgetPolicy {
            session_usd_cap: cfg.budget_session_usd,
            daily_usd_cap: cfg.budget_daily_usd,
            action: match cfg.budget_action.as_str() {
                "fallback-local" => BudgetAction::FallbackLocal,
                "pause-cloud" => BudgetAction::PauseCloud,
                _ => BudgetAction::Warn,
            },
        },
        session_usd,
        daily_usd,
    );
    Json(json!({ "ok": true, "summary": summary, "budget": budget })).into_response()
}

pub(crate) async fn api_usage_events(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<UsageQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let limit = q.limit.unwrap_or(100).clamp(1, 500);
    let events = st
        .store
        .lock()
        .list_usage_events(q.session_id, limit)
        .unwrap_or_default();
    Json(json!({ "ok": true, "events": events })).into_response()
}

// ── Routed Multi-Protocol Translation Execution (with Variants, Rotation, Cost & Budget!) ──

#[allow(dead_code)]
pub(crate) struct RoutedTextOutcome {
    pub text: String,
    pub usage: TokenUsage,
    pub cost_usd: f64,
    pub provider_id: String,
    pub model_id: String,
    pub variant: Option<String>,
    pub latency_ms: u64,
    pub ttft_ms: u64,
}

fn record_usage_row(
    st: &DaemonState,
    task: &str,
    provider_id: &str,
    account_id: Option<&str>,
    model_id: &str,
    variant: Option<&str>,
    usage: &TokenUsage,
    cost_usd: f64,
    latency_ms: u64,
    ttft_ms: u64,
    ok: bool,
    err_kind: Option<&str>,
) {
    let sid = st.capture.lock().active_session_id;
    let _ = st.store.lock().add_usage_event(&UsageEventRow {
        id: 0,
        session_id: sid,
        ts: unix_now(),
        task: task.to_string(),
        provider_id: provider_id.to_string(),
        account_id: account_id.map(String::from),
        model_id: model_id.to_string(),
        variant: variant.map(String::from),
        input_tokens: usage.input_tokens as i64,
        output_tokens: usage.output_tokens as i64,
        reasoning_tokens: usage.reasoning_tokens as i64,
        cache_read_tokens: usage.cache_read_tokens as i64,
        cache_write_tokens: usage.cache_write_tokens as i64,
        audio_seconds: usage.audio_seconds,
        cost_usd,
        latency_ms: latency_ms as i64,
        ttft_ms: ttft_ms as i64,
        status: if ok { "ok".into() } else { "error".into() },
        error_kind: err_kind.map(String::from),
    });
    if cost_usd > 0.0 || usage.input_tokens > 0 || usage.output_tokens > 0 {
        st.emit_provider_event(
            "usage.updated",
            json!({
                "session_id": sid,
                "provider_id": provider_id,
                "model_id": model_id,
                "cost_usd": cost_usd,
                "input_tokens": usage.input_tokens,
                "output_tokens": usage.output_tokens,
            }),
        );
    }
}

/// Check Privacy Mode hard lock + Budget cap before calling any cloud provider.
/// Locality is decided strictly by the resolved URL (never by provider ID alone),
/// so a remote `base_url` configured under e.g. `ollama` cannot bypass Privacy Mode.
pub(crate) fn check_route_allowed(
    st: &DaemonState,
    provider_id: &str,
    base_url: &str,
) -> Result<(), String> {
    let cfg = st.pipeline_cfg.lock().clone();
    let is_local = is_loopback_url(base_url);
    if cfg.privacy_mode && !is_local {
        return Err(format!(
            "Privacy Mode is enabled: blocked cloud request to '{provider_id}' ({base_url})"
        ));
    }
    if !is_local && (cfg.budget_session_usd.is_some() || cfg.budget_daily_usd.is_some()) {
        let daily_usd = st
            .store
            .lock()
            .usage_total_cost(range_since_epoch(Some("today")), None)
            .unwrap_or(0.0);
        let active_sid = st.capture.lock().active_session_id;
        let session_usd = active_sid
            .and_then(|sid| st.store.lock().usage_total_cost(0.0, Some(sid)).ok())
            .unwrap_or(0.0);
        let budget = evaluate_budget(
            &BudgetPolicy {
                session_usd_cap: cfg.budget_session_usd,
                daily_usd_cap: cfg.budget_daily_usd,
                action: match cfg.budget_action.as_str() {
                    "fallback-local" => BudgetAction::FallbackLocal,
                    "pause-cloud" => BudgetAction::PauseCloud,
                    _ => BudgetAction::Warn,
                },
            },
            session_usd,
            daily_usd,
        );
        if budget.warning {
            st.emit_provider_event("budget.warning", json!(budget));
        }
        if budget.exceeded && budget.action != BudgetAction::Warn {
            return Err(format!(
                "Cloud budget cap reached (${:.4} today / ${:.4} session)",
                daily_usd, session_usd
            ));
        }
    }
    Ok(())
}

/// Execute one routed text/translation call (non-streaming or SSE streaming) using the exact
/// `models.dev` protocol, compatibility flags, reasoning variant, multi-account rotation,
/// retry policy, token usage, and USD cost tracking!
#[allow(clippy::too_many_arguments)]
pub(crate) async fn execute_routed_text(
    st: &DaemonState,
    task: &str,
    model_ref: &ModelRef,
    system: String,
    messages: Vec<ChatMessage>,
    stream_ctx: Option<StreamCtx<'_>>,
    variant_policy: &str,
    live: bool,
    override_api_key: Option<&str>,
    override_base_url: Option<&str>,
) -> Result<RoutedTextOutcome, String> {
    let pid = canonical_provider_alias(&model_ref.provider_id);
    let custom_def = st.vault_v2.get_custom_provider(&pid);
    let privacy = st.pipeline_cfg.lock().privacy_mode;
    let env_keys = st
        .catalog
        .get_provider(&pid)
        .map(|p| p.env)
        .unwrap_or_default();

    let mut candidates = if let Some(ek) = override_api_key.filter(|s| !s.is_empty()) {
        vec![engine_providers::ResolvedCredential {
            account_id: None,
            source: "explicit".into(),
            provider_id: pid.clone(),
            label: "explicit".into(),
            auth_kind: engine_providers::AuthKind::ApiKey,
            api_key: ek.to_string(),
            oauth: None,
            base_url: override_base_url.map(String::from),
            auth_header_mode: None,
            setup_vars: BTreeMap::new(),
            extra_headers: BTreeMap::new(),
            default_models: Default::default(),
        }]
    } else {
        st.vault_v2.resolve_candidates(&pid, &env_keys, !privacy)
    };
    if candidates.is_empty() {
        // Local keyless servers (lmstudio/ollama/local-gguf) work without a vault entry.
        candidates.push(engine_providers::ResolvedCredential {
            account_id: None,
            source: if matches!(pid.as_str(), "lmstudio" | "ollama" | "local-gguf") {
                "local"
            } else {
                "none"
            }
            .into(),
            provider_id: pid.clone(),
            label: "local".into(),
            auth_kind: engine_providers::AuthKind::ApiKey,
            api_key: String::new(),
            oauth: None,
            base_url: None,
            auth_header_mode: None,
            setup_vars: BTreeMap::new(),
            extra_headers: BTreeMap::new(),
            default_models: Default::default(),
        });
    }

    let mut model_id = if !model_ref.model_id.trim().is_empty() {
        model_ref.model_id.clone()
    } else if let Some(cp) = &custom_def {
        cp.models.first().map(|m| m.id.clone()).unwrap_or_default()
    } else if pid == "local-gguf" {
        crate::resolve_local_gguf_model(st, "")
            .map(|r| r.id)
            .unwrap_or_default()
    } else {
        candidates[0]
            .default_models
            .translation
            .clone()
            .or_else(|| st.catalog.default_model_for(&pid, ModelType::Chat))
            .ok_or_else(|| {
                format!("No default model found for provider '{pid}'; pick a model explicitly.")
            })?
    };

    // Auto-start & verify bundled `llama-server` when routing to `local-gguf`!
    let auto_local_gguf_url = if pid == "local-gguf" && override_base_url.is_none() {
        let (live_url, clean_id, _, _) =
            crate::ensure_local_gguf_ready_and_loaded(st, &model_id).await?;
        model_id = clean_id;
        Some(live_url)
    } else {
        None
    };

    let cat_model = st.catalog.get_model(&pid, &model_id);
    let cost_spec = cat_model
        .as_ref()
        .map(|m| m.cost.clone())
        .or_else(|| {
            custom_def.as_ref().and_then(|cp| {
                cp.models
                    .iter()
                    .find(|m| m.id == model_id)
                    .map(|cm| ModelCost {
                        input: cm.input_cost_per_million.unwrap_or(0.0),
                        output: cm.output_cost_per_million.unwrap_or(0.0),
                        ..Default::default()
                    })
            })
        })
        .unwrap_or_default();

    let resolved_variant = cat_model.as_ref().and_then(|m| {
        pick_variant_for_policy(variant_policy, model_ref.variant.as_deref(), &m.variants)
    });
    let timeout_cfg = engine_providers::timeouts_for_model(
        live,
        cat_model.as_ref().and_then(|m| m.family.as_deref()),
        st.pipeline_cfg.lock().request_timeout_ms,
        None,
        None,
    );
    let want_stream = stream_ctx.is_some();

    let mut last_err = String::from("No usable provider credentials");
    let max_tries = candidates.len().min(4);
    for mut cred in candidates.into_iter().take(max_tries) {
        let local_llm_url = if pid == "local-gguf" {
            auto_local_gguf_url
                .clone()
                .or_else(|| st.llm_mgr.lock().base_url())
        } else {
            None
        };
        let eff_base_override = override_base_url
            .filter(|s| !s.trim().is_empty())
            .or(local_llm_url.as_deref())
            .or_else(|| {
                if pid == "local-gguf" {
                    None
                } else {
                    cred.base_url.as_deref()
                }
            });
        let mut extra_headers = custom_def
            .as_ref()
            .map(|c| c.extra_headers.clone())
            .unwrap_or_default();
        extra_headers.extend(cred.extra_headers.clone());

        let mut route = if let Some(cp) = &custom_def {
            RouteSpec {
                provider_id: cp.id.clone(),
                model_id: model_id.clone(),
                protocol: cp.protocol.clone(),
                base_url: eff_base_override.unwrap_or(&cp.base_url).to_string(),
                path: None,
                compat: Default::default(),
                temperature_allowed: cp
                    .models
                    .iter()
                    .find(|m| m.id == model_id)
                    .and_then(|m| m.temperature)
                    .unwrap_or(true),
                reasoning: Default::default(),
                variant: resolved_variant.as_ref().map(|v| v.id.clone()),
                service_tier: None,
                auth_header_mode: cp.auth_header_mode.clone(),
                extra_headers,
                extra_body: cp.extra_body.clone(),
                unresolved_vars: vec![],
            }
        } else if pid == "local-gguf" {
            let base = eff_base_override
                .map(String::from)
                .unwrap_or_else(|| crate::default_base_url("local-gguf").to_string());
            local_openai_route_spec(
                &pid,
                model_id.clone(),
                base,
                cred.auth_header_mode.clone(),
                extra_headers,
                resolved_variant.as_ref().map(|v| v.id.clone()),
            )
        } else {
            match st.catalog.resolve_route(
                &pid,
                &model_id,
                &[
                    "chat-completions",
                    "messages",
                    "responses",
                    "generate-content",
                    "cohere-chat",
                    "converse",
                ],
                eff_base_override,
                cred.auth_header_mode.as_deref(),
                &cred.setup_vars,
                extra_headers.clone(),
                resolved_variant.as_ref().map(|v| v.id.clone()),
                None,
            ) {
                Ok(r) => r,
                Err(_) if matches!(pid.as_str(), "lmstudio" | "ollama" | "openai-compatible") => {
                    let base = eff_base_override
                        .map(String::from)
                        .or_else(|| {
                            st.vault
                                .get_provider(&pid)
                                .ok()
                                .flatten()
                                .and_then(|c| c.base_url)
                        })
                        .unwrap_or_else(|| crate::default_base_url(&pid).to_string());
                    local_openai_route_spec(
                        &pid,
                        model_id.clone(),
                        base,
                        cred.auth_header_mode.clone(),
                        extra_headers,
                        resolved_variant.as_ref().map(|v| v.id.clone()),
                    )
                }
                Err(e) => return Err(e),
            }
        };
        check_route_allowed(st, &pid, &route.base_url)?;
        let t0 = Instant::now();

        // Refresh expiring OAuth access tokens before sending this candidate's request.
        if let Some(res) = refresh_oauth_if_expiring(
            st,
            &pid,
            cred.account_id.as_deref(),
            cred.oauth.as_ref(),
        )
        .await
        {
            match res {
                Ok(updated) => {
                    if let Some(aid) = cred.account_id.as_deref() {
                        if let Some(fresh) = st.vault_v2.get_account_credential(aid) {
                            cred.api_key = fresh.api_key;
                            cred.oauth = fresh.oauth.or(Some(updated));
                        } else {
                            cred.api_key = updated.access.clone();
                            cred.oauth = Some(updated);
                        }
                    }
                }
                Err(e) => {
                    let msg = engine_providers::redact_text(&e);
                    let latency_ms = t0.elapsed().as_millis() as u64;
                    if let Some(aid) = cred.account_id.as_deref() {
                        st.vault_v2.record_account_health(
                            aid,
                            false,
                            Some(latency_ms),
                            Some(engine_providers::ErrorKind::Authentication),
                            Some(&msg),
                            None,
                            None,
                        );
                    }
                    record_usage_row(
                        st,
                        task,
                        &pid,
                        cred.account_id.as_deref(),
                        &model_id,
                        route.variant.as_deref(),
                        &TokenUsage::default(),
                        0.0,
                        latency_ms,
                        0,
                        false,
                        Some(engine_providers::ErrorKind::Authentication.as_str()),
                    );
                    last_err = format!("OAuth refresh failed: {msg}");
                    continue;
                }
            }
        }

        // Never leak a stored vault key to a different caller-supplied base_url.
        let override_base = override_base_url.map(str::trim).filter(|s| !s.is_empty());
        if override_api_key.is_none() && override_base.is_some() {
            let has_secret = cred.account_id.is_some()
                || !cred.api_key.trim().is_empty()
                || cred.oauth.is_some()
                || cred
                    .extra_headers
                    .keys()
                    .any(|k| engine_providers::secret::is_sensitive_header(k))
                || custom_def.as_ref().is_some_and(|c| {
                    c.extra_headers
                        .keys()
                        .any(|k| engine_providers::secret::is_sensitive_header(k))
                });
            if has_secret {
                let expected = local_llm_url
                    .as_deref()
                    .map(String::from)
                    .or_else(|| custom_def.as_ref().map(|c| c.base_url.clone()))
                    .or_else(|| cred.base_url.clone())
                    .or_else(|| {
                        st.catalog
                            .get_provider(&pid)
                            .and_then(|p| p.default_base_url)
                    });
                let allowed = override_base
                    .zip(expected.as_deref())
                    .is_some_and(|(ov, ex)| base_urls_equal(ov, ex));
                if !allowed {
                    return Err(
                        "Refusing to send stored vault API key to a custom base_url.".into(),
                    );
                }
            }
        }

        if let Err(e) = apply_oauth_provider_routing(
            st,
            &pid,
            if override_api_key.is_some() {
                AuthKind::ApiKey
            } else {
                cred.auth_kind
            },
            override_base.is_none(),
            &mut cred.api_key,
            &mut route.base_url,
            Some(&mut route.protocol),
            Some(&mut route.path),
            &mut route.extra_headers,
        )
        .await
        {
            last_err = e;
            continue;
        }
        check_route_allowed(st, &pid, &route.base_url)?;

        let eff_max_tokens: u64 = if task == "translate" || task == "live_translate" {
            let last_chars = messages
                .last()
                .map(|m| m.content.chars().count())
                .unwrap_or(0);
            (last_chars.saturating_mul(4) as u64).clamp(160, 512)
        } else {
            512
        };
        let built = build_text_request(
            &route,
            &cred.api_key,
            &cred.setup_vars,
            &TextRequestPayload {
                system: system.clone(),
                messages: messages.clone(),
                max_tokens: eff_max_tokens,
                temperature: Some(0.22),
                stream: want_stream && route.protocol != "converse",
                variant: resolved_variant.clone(),
                prompt_cache_key: Some(format!("seavoice:{task}")),
            },
        )?;

        let client = if is_loopback_url(&route.base_url) {
            &st.local_http
        } else {
            &st.http
        };
        let mut rb = client
            .post(&built.url)
            .timeout(timeout_cfg.total)
            .json(&built.body);
        for (k, v) in &built.headers {
            if !k.eq_ignore_ascii_case("content-type") {
                rb = rb.header(k, v);
            }
        }

        let resp = match rb.send().await {
            Ok(r) => r,
            Err(_e) if pid == "lmstudio" => {
                crate::ensure_lmstudio_ready_and_loaded(st, &route.base_url, &model_id).await?;
                let mut retry = client
                    .post(&built.url)
                    .timeout(timeout_cfg.total)
                    .json(&built.body);
                for (k, v) in &built.headers {
                    if !k.eq_ignore_ascii_case("content-type") {
                        retry = retry.header(k, v);
                    }
                }
                match retry.send().await {
                    Ok(r) => r,
                    Err(e2) => {
                        last_err = engine_providers::redact_text(&e2.to_string());
                        continue;
                    }
                }
            }
            Err(e) => {
                let ce = classify_transport_error(&pid, &e.to_string(), e.is_timeout());
                if let Some(aid) = cred.account_id.as_deref() {
                    st.vault_v2.record_account_health(
                        aid,
                        false,
                        Some(t0.elapsed().as_millis() as u64),
                        Some(ce.kind),
                        Some(&ce.message),
                        None,
                        None,
                    );
                }
                record_usage_row(
                    st,
                    task,
                    &pid,
                    cred.account_id.as_deref(),
                    &model_id,
                    route.variant.as_deref(),
                    &TokenUsage::default(),
                    0.0,
                    t0.elapsed().as_millis() as u64,
                    0,
                    false,
                    Some(ce.kind.as_str()),
                );
                last_err = format!("{} ({})", ce.message, ce.fix_hint);
                continue;
            }
        };

        let status = resp.status();
        let rh = headers_to_btree(resp.headers());
        if !status.is_success() {
            let body = resp.text().await.unwrap_or_default();
            let ce = classify_http_failure(&pid, status.as_u16(), &body, &rh);
            let cd = ce.kind.should_rotate_account().then(|| {
                ce.retry_after_ms
                    .map(|ms| (ms / 1000).max(15))
                    .unwrap_or(60)
            });
            if let Some(aid) = cred.account_id.as_deref() {
                st.vault_v2.record_account_health(
                    aid,
                    false,
                    Some(t0.elapsed().as_millis() as u64),
                    Some(ce.kind),
                    Some(&ce.message),
                    ce.rate_limit.clone(),
                    cd,
                );
            }
            record_usage_row(
                st,
                task,
                &pid,
                cred.account_id.as_deref(),
                &model_id,
                route.variant.as_deref(),
                &TokenUsage::default(),
                0.0,
                t0.elapsed().as_millis() as u64,
                0,
                false,
                Some(ce.kind.as_str()),
            );
            last_err = format!("HTTP {}: {} — {}", status.as_u16(), ce.message, ce.fix_hint);
            if status.as_u16() == 404 {
                let mlow = ce.message.to_ascii_lowercase();
                if mlow.contains("no longer available")
                    || mlow.contains("not found")
                    || mlow.contains("does not exist")
                    || mlow.contains("no provider serves")
                    || mlow.contains("model")
                {
                    st.mark_route_unavailable(&pid, &model_id, ce.message.clone());
                }
            }
            if ce.kind.should_rotate_account() {
                st.emit_provider_event("route.failover", json!({ "provider_id": pid, "reason": ce.kind.as_str(), "rotating_account": true }));
                continue;
            }
            return Err(last_err);
        }

        // Parse streaming or non-streaming response.
        let mut final_text = String::new();
        let mut usage = TokenUsage::default();
        let mut ttft_ms = 0u64;
        if want_stream && route.protocol != "converse" {
            let sctx = stream_ctx.unwrap();
            let uid = sctx.utterance_id;
            let speaker = sctx.speaker;
            let original = sctx.original;
            let target_lang = sctx.target_lang;
            let source_lang = sctx.source_lang;
            let dispatch_token = sctx.dispatch_token;
            let start_gen = st.live_reset_gen.load(std::sync::atomic::Ordering::Relaxed);
            let start_config_gen = st.config_gen();
            let mut stream = resp.bytes_stream();
            let mut sse_buf: Vec<u8> = Vec::new();
            let mut last_emit = Instant::now();
            loop {
                let chunk = match tokio::time::timeout(timeout_cfg.chunk, stream.next()).await {
                    Ok(Some(Ok(bytes))) => bytes,
                    Ok(Some(Err(e))) => {
                        let ce = classify_transport_error(&pid, &e.to_string(), e.is_timeout());
                        let latency_ms = t0.elapsed().as_millis() as u64;
                        if let Some(aid) = cred.account_id.as_deref() {
                            st.vault_v2.record_account_health(
                                aid,
                                false,
                                Some(latency_ms),
                                Some(ce.kind),
                                Some(&ce.message),
                                None,
                                None,
                            );
                        }
                        record_usage_row(
                            st,
                            task,
                            &pid,
                            cred.account_id.as_deref(),
                            &model_id,
                            route.variant.as_deref(),
                            &TokenUsage::default(),
                            0.0,
                            latency_ms,
                            0,
                            false,
                            Some(ce.kind.as_str()),
                        );
                        return Err(format!("{} ({})", ce.message, ce.fix_hint));
                    }
                    Ok(None) => break,
                    Err(_) => {
                        let latency_ms = t0.elapsed().as_millis() as u64;
                        let msg = format!(
                            "Stream timed out after {} ms waiting for the next chunk",
                            timeout_cfg.chunk.as_millis()
                        );
                        if let Some(aid) = cred.account_id.as_deref() {
                            st.vault_v2.record_account_health(
                                aid,
                                false,
                                Some(latency_ms),
                                Some(engine_providers::ErrorKind::Timeout),
                                Some(&msg),
                                None,
                                None,
                            );
                        }
                        record_usage_row(
                            st,
                            task,
                            &pid,
                            cred.account_id.as_deref(),
                            &model_id,
                            route.variant.as_deref(),
                            &TokenUsage::default(),
                            0.0,
                            latency_ms,
                            0,
                            false,
                            Some(engine_providers::ErrorKind::Timeout.as_str()),
                        );
                        return Err(msg);
                    }
                };
                if st.live_reset_gen.load(std::sync::atomic::Ordering::Relaxed) != start_gen {
                    return Err("cancelled by live reset".into());
                }
                if st.config_gen() != start_config_gen {
                    return Err(CONFIG_CHANGED_ERR.into());
                }
                if let Some(tok) = dispatch_token {
                    if !st.is_current_dispatch(uid, tok) {
                        return Err(SUPERSEDED_ERR.into());
                    }
                }
                let bytes = chunk;
                sse_buf.extend_from_slice(&bytes);
                while let Some(nl) = sse_buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = sse_buf.drain(..=nl).collect();
                    let line = String::from_utf8_lossy(&line_bytes).trim().to_string();
                    let Some(data) = line.strip_prefix("data:").map(str::trim) else {
                        continue;
                    };
                    let (delta, u) = parse_sse_delta(&route.protocol, data);
                    if let Some(uu) = u {
                        if uu.input_tokens > 0 {
                            usage.input_tokens = uu.input_tokens;
                        }
                        if uu.output_tokens > 0 {
                            usage.output_tokens = uu.output_tokens;
                        }
                        if uu.reasoning_tokens > 0 {
                            usage.reasoning_tokens = uu.reasoning_tokens;
                        }
                        if uu.cache_read_tokens > 0 {
                            usage.cache_read_tokens = uu.cache_read_tokens;
                        }
                        if uu.cache_write_tokens > 0 {
                            usage.cache_write_tokens = uu.cache_write_tokens;
                        }
                    }
                    if let Some(d) = delta {
                        final_text.push_str(&d);
                        let cleaned = crate::live_pro::clean_subtitle_translation(
                            original,
                            &final_text,
                            target_lang,
                        );
                        if engine_core::detect_repetition_loop(&cleaned) {
                            return Err("Model entered a repetition loop (RepetitionError)".into());
                        }
                        if !cleaned.is_empty() {
                            if ttft_ms == 0 {
                                ttft_ms = t0.elapsed().as_millis() as u64;
                            }
                            if last_emit.elapsed() >= Duration::from_millis(65) {
                                last_emit = Instant::now();
                                // Record (not just broadcast) so the 4s state poll
                                // sees the same token stream the SSE client does
                                // and cannot revert the line to the empty ASR
                                // partial. Lang must be the source language, not "".
                                st.record_and_broadcast(LiveSubtitleLine {
                                    id: uid,
                                    speaker: speaker.to_string(),
                                    original: original.to_string(),
                                    translation: cleaned,
                                    lang: source_lang.to_string(),
                                    partial: true,
                                });
                            }
                        }
                    }
                }
            }
            // Flush final SSE `data:` line even when upstream closes without a trailing newline.
            if !sse_buf.is_empty() {
                let line = String::from_utf8_lossy(&sse_buf).trim().to_string();
                if let Some(data) = line.strip_prefix("data:").map(str::trim) {
                    let (delta, u) = parse_sse_delta(&route.protocol, data);
                    if let Some(uu) = u {
                        if uu.input_tokens > 0 {
                            usage.input_tokens = uu.input_tokens;
                        }
                        if uu.output_tokens > 0 {
                            usage.output_tokens = uu.output_tokens;
                        }
                        if uu.reasoning_tokens > 0 {
                            usage.reasoning_tokens = uu.reasoning_tokens;
                        }
                        if uu.cache_read_tokens > 0 {
                            usage.cache_read_tokens = uu.cache_read_tokens;
                        }
                        if uu.cache_write_tokens > 0 {
                            usage.cache_write_tokens = uu.cache_write_tokens;
                        }
                    }
                    if let Some(d) = delta {
                        final_text.push_str(&d);
                        let cleaned = crate::live_pro::clean_subtitle_translation(
                            original,
                            &final_text,
                            target_lang,
                        );
                        if engine_core::detect_repetition_loop(&cleaned) {
                            return Err("Model entered a repetition loop (RepetitionError)".into());
                        }
                    }
                }
            }
        } else {
            let is_sse = rh
                .get("content-type")
                .is_some_and(|ct| ct.to_ascii_lowercase().contains("text/event-stream"));
            let body_text = resp.text().await.map_err(|e| e.to_string())?;
            let parsed = if is_sse
                || body_text.trim_start().starts_with("event:")
                || body_text.trim_start().starts_with("data:")
            {
                parse_sse_text_response(&route.protocol, &body_text)?
            } else {
                let v: Value = serde_json::from_str(&body_text).map_err(|e| e.to_string())?;
                parse_text_response(&route.protocol, &v)
            };
            final_text = parsed.text;
            usage = parsed.usage;
        }

        let latency_ms = t0.elapsed().as_millis() as u64;
        if ttft_ms == 0 {
            ttft_ms = latency_ms;
        }
        let cost_usd = estimate_cost_usd(&cost_spec, &usage, route.service_tier.as_deref());
        if let Some(aid) = cred.account_id.as_deref() {
            st.vault_v2.record_account_health(
                aid,
                true,
                Some(latency_ms),
                None,
                None,
                engine_providers::classify::parse_rate_limit_details(&rh),
                None,
            );
        }
        record_usage_row(
            st,
            task,
            &pid,
            cred.account_id.as_deref(),
            &model_id,
            route.variant.as_deref(),
            &usage,
            cost_usd,
            latency_ms,
            ttft_ms,
            true,
            None,
        );

        st.clear_route_unavailable(&pid, &model_id);
        return Ok(RoutedTextOutcome {
            text: final_text,
            usage,
            cost_usd,
            provider_id: pid,
            model_id,
            variant: route.variant,
            latency_ms,
            ttft_ms,
        });
    }

    Err(last_err)
}

#[cfg(test)]
mod privacy_tests {
    use super::*;

    #[tokio::test]
    async fn privacy_mode_blocks_local_provider_id_with_remote_base_url() {
        let dir = std::env::temp_dir().join(format!("seavoice-priv-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let st = crate::DaemonState::new(Some(dir.join("priv.db")), false).expect("test state");
        {
            let mut cfg = st.pipeline_cfg.lock();
            cfg.privacy_mode = true;
        }
        assert!(check_route_allowed(&st, "ollama", "https://example.com/v1").is_err());
        assert!(check_route_allowed(&st, "lmstudio", "https://evil.example/v1").is_err());
        assert!(check_route_allowed(&st, "local-gguf", "https://example.com/v1").is_err());
        assert!(check_route_allowed(&st, "ollama", "http://127.0.0.1:11434/v1").is_ok());
        assert!(check_route_allowed(&st, "lmstudio", "http://localhost:1234/v1").is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
