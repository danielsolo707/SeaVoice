//! Complete models.dev v2 catalog loader, ETag/digest background refresh,
//! alias collapse, semantic version sorting, speed-tier expansion, and small-model picker.
//! Ported from opencode's `models-dev.ts` and `opencode-pickers/src/order.rs`.

use crate::schema::{
    canonical_provider_alias, resolve_url_templates, ApiCompat, ApiEndpoint,
    CatalogModel, CatalogProvider, CostTierOverride, DateCostCase, ModelCost, ModelLimits,
    ModelStatus, ModelType, PromotionInfo, ProviderFormField, ProviderSummary, ReasoningBudget,
    ReasoningSpec, RouteSpec, SpeedTierInfo,
};
use crate::variants::{pick_default_variant, resolve_variants};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const BUNDLED_CATALOG_GZ: &[u8] = include_bytes!("../assets/models-dev.v2.json.gz");
pub const DEFAULT_MODELS_DEV_URL: &str =
    "https://models.dev/experimental/v2.0/api.json?type=chat,transcription,speech,realtime,embedding,image,video,decision&include=openai-codex,openai-chatgpt,google-ai-plan";
pub const CACHE_SCHEMA_VERSION: u32 = 2;
pub const DEFAULT_REFRESH_TTL: Duration = Duration::from_secs(5 * 60);
const MAX_CATALOG_BYTES: u64 = 64 * 1024 * 1024;

fn format_error_chain(err: &dyn std::error::Error) -> String {
    let mut parts = vec![err.to_string()];
    let mut cur = err.source();
    while let Some(src) = cur {
        let s = src.to_string();
        if !s.is_empty() && !parts.last().is_some_and(|p| p.contains(&s)) {
            parts.push(s);
        }
        cur = src.source();
    }
    crate::secret::redact_text(&parts.join(": "))
}

fn decode_catalog_bytes(raw: &[u8], content_encoding: Option<&str>) -> Result<Vec<u8>, String> {
    let header_gzip = content_encoding.is_some_and(|ce| ce.to_ascii_lowercase().contains("gzip"));
    let magic_gzip = raw.len() >= 2 && raw[0] == 0x1f && raw[1] == 0x8b;
    if !header_gzip && !magic_gzip {
        if (raw.len() as u64) > MAX_CATALOG_BYTES {
            return Err("models.dev catalog payload exceeded maximum allowed size (64 MiB)".into());
        }
        return Ok(raw.to_vec());
    }
    let mut decoder = GzDecoder::new(raw).take(MAX_CATALOG_BYTES + 1);
    let mut out = Vec::new();
    decoder
        .read_to_end(&mut out)
        .map_err(|e| format!("Failed to decompress gzip models.dev catalog: {e}"))?;
    if (out.len() as u64) > MAX_CATALOG_BYTES {
        return Err("models.dev gzip catalog exceeded maximum allowed size (64 MiB)".into());
    }
    Ok(out)
}

/// Self-hosted / local providers that live in SeaVoice's Local Providers section,
/// not in the External APIs catalog (`ollama-cloud` is a hosted API, so it stays external).
pub fn is_local_provider_id(id: &str) -> bool {
    matches!(
        id.trim().to_ascii_lowercase().as_str(),
        "ollama" | "lmstudio" | "vllm" | "llama.cpp" | "atomic-chat" | "lynkr" | "privatemode-ai" | "qvac"
    )
}

const SLOWER_TIERS: &[&str] = &["standby", "flex"];
const TIER_ORDER: &[&str] = &["standby", "flex", "priority", "fast", "ultrafast"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogMeta {
    pub schema_version: u32,
    pub source_url: String,
    pub updated_at_epoch: u64,
    pub sha256: String,
    #[serde(default)]
    pub etag: Option<String>,
    pub provider_count: usize,
    pub model_count: usize,
    pub type_counts: BTreeMap<String, usize>,
    pub from_cache: bool,
    #[serde(default)]
    pub last_refresh_error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct CatalogSnapshot {
    pub meta: CatalogMeta,
    pub providers: BTreeMap<String, CatalogProvider>,
    pub skipped_models: usize,
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn utc_today_iso() -> String {
    let days = (unix_now() / 86_400) as i64;
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(m <= 2);
    format!("{year:04}-{m:02}-{d:02}")
}

fn gunzip_bytes(gz: &[u8]) -> Result<Vec<u8>, String> {
    let mut dec = GzDecoder::new(gz);
    let mut out = Vec::with_capacity(gz.len() * 12);
    dec.read_to_end(&mut out).map_err(|e| format!("gzip decode failed: {e}"))?;
    Ok(out)
}

fn gzip_bytes(raw: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = GzEncoder::new(Vec::new(), Compression::default());
    enc.write_all(raw).map_err(|e| format!("gzip encode failed: {e}"))?;
    enc.finish().map_err(|e| format!("gzip finish failed: {e}"))
}

fn featured_rank_for(id: &str) -> Option<u16> {
    match id {
        "openrouter" => Some(1),
        "openai" => Some(2),
        "anthropic" => Some(3),
        "google" => Some(4),
        "groq" => Some(5),
        "deepseek" => Some(6),
        "deepgram" => Some(7),
        "soniox" => Some(8),
        "xai" => Some(9),
        "mistral" => Some(10),
        "elevenlabs" => Some(11),
        "assemblyai" => Some(12),
        "cartesia" => Some(13),
        "fireworks-ai" => Some(14),
        "togetherai" => Some(15),
        "deepinfra" => Some(16),
        "cerebras" => Some(17),
        "alibaba" => Some(18),
        "moonshotai" => Some(19),
        "cohere" => Some(20),
        "azure" => Some(21),
        "amazon-bedrock" => Some(22),
        "google-vertex" => Some(23),
        "cloudflare-workers-ai" => Some(24),
        "cloudflare-ai-gateway" => Some(25),
        "vercel" => Some(26),
        "venice" => Some(27),
        "lmstudio" => Some(28),
        "ollama" => Some(29),
        "opencode" => Some(30),
        _ => None,
    }
}

fn setup_fields_for(id: &str) -> Vec<ProviderFormField> {
    match id {
        "azure" => vec![
            ProviderFormField {
                key: "AZURE_RESOURCE_NAME".into(),
                label: "Azure Resource Name".into(),
                placeholder: "my-openai-resource".into(),
                description: "Subdomain of https://<resource>.openai.azure.com".into(),
                required: true,
                default_value: None,
                options: vec![],
            },
            ProviderFormField {
                key: "AZURE_API_VERSION".into(),
                label: "API Version".into(),
                placeholder: "2025-01-01-preview".into(),
                description: "Optional Azure OpenAI API version".into(),
                required: false,
                default_value: Some("2025-01-01-preview".into()),
                options: vec![],
            },
        ],
        "cloudflare-workers-ai" => vec![ProviderFormField {
            key: "CLOUDFLARE_ACCOUNT_ID".into(),
            label: "Cloudflare Account ID".into(),
            placeholder: "32-char hex account ID".into(),
            description: "Found in Cloudflare Dashboard → Workers & Pages".into(),
            required: true,
            default_value: None,
            options: vec![],
        }],
        "cloudflare-ai-gateway" => vec![
            ProviderFormField {
                key: "CLOUDFLARE_ACCOUNT_ID".into(),
                label: "Cloudflare Account ID".into(),
                placeholder: "account-id".into(),
                description: "Your Cloudflare account identifier".into(),
                required: true,
                default_value: None,
                options: vec![],
            },
            ProviderFormField {
                key: "CLOUDFLARE_GATEWAY_ID".into(),
                label: "Gateway ID".into(),
                placeholder: "my-gateway".into(),
                description: "Name of your Cloudflare AI Gateway".into(),
                required: true,
                default_value: None,
                options: vec![],
            },
        ],
        "amazon-bedrock" => vec![
            ProviderFormField {
                key: "AWS_REGION".into(),
                label: "AWS Region".into(),
                placeholder: "us-east-1".into(),
                description: "Bedrock Runtime region".into(),
                required: true,
                default_value: Some("us-east-1".into()),
                options: vec!["us-east-1".into(), "us-west-2".into(), "eu-west-2".into(), "eu-central-1".into(), "ap-northeast-1".into()],
            },
            ProviderFormField {
                key: "AWS_ACCESS_KEY_ID".into(),
                label: "AWS Access Key ID".into(),
                placeholder: "AKIA...".into(),
                description: "Used for AWS SigV4 signing (stored encrypted in DPAPI Vault)".into(),
                required: true,
                default_value: None,
                options: vec![],
            },
            ProviderFormField {
                key: "AWS_SECRET_ACCESS_KEY".into(),
                label: "AWS Secret Access Key".into(),
                placeholder: "••••••••".into(),
                description: "Paired secret key for SigV4".into(),
                required: true,
                default_value: None,
                options: vec![],
            },
            ProviderFormField {
                key: "AWS_SESSION_TOKEN".into(),
                label: "Session Token (optional)".into(),
                placeholder: "".into(),
                description: "Required only for temporary STS credentials".into(),
                required: false,
                default_value: None,
                options: vec![],
            },
        ],
        "google-vertex" => vec![
            ProviderFormField {
                key: "GOOGLE_VERTEX_PROJECT".into(),
                label: "GCP Project ID".into(),
                placeholder: "my-gcp-project".into(),
                description: "Google Cloud project ID for Vertex AI".into(),
                required: true,
                default_value: None,
                options: vec![],
            },
            ProviderFormField {
                key: "GOOGLE_VERTEX_LOCATION".into(),
                label: "Location / Region".into(),
                placeholder: "us-central1".into(),
                description: "Vertex endpoint region (or 'global')".into(),
                required: true,
                default_value: Some("us-central1".into()),
                options: vec!["us-central1".into(), "us-east5".into(), "europe-west1".into(), "global".into()],
            },
        ],
        _ => Vec::new(),
    }
}

fn auth_modes_for(id: &str) -> Vec<String> {
    match id {
        "amazon-bedrock" => vec!["aws-sigv4".into(), "env".into(), "api-key".into()],
        "google-vertex" => vec!["google-adc".into(), "api-key".into(), "env".into()],
        "openai" | "anthropic" | "google" | "openrouter" | "github-copilot" => {
            vec!["api-key".into(), "env".into(), "oauth".into()]
        }
        "lmstudio" | "ollama" => vec!["local".into(), "api-key".into()],
        _ => vec!["api-key".into(), "env".into()],
    }
}

pub fn default_auth_header_mode(provider_id: &str, protocol: &str) -> &'static str {
    if provider_id == "amazon-bedrock" || protocol == "converse" {
        "aws-sigv4"
    } else if provider_id == "deepgram" {
        "token"
    } else if provider_id == "assemblyai" {
        "raw"
    } else if provider_id == "elevenlabs" {
        "xi-api-key"
    } else if provider_id == "azure" {
        "api-key"
    } else if protocol == "messages" {
        "x-api-key"
    } else if protocol == "generate-content" || protocol == "interactions" {
        "x-goog-api-key"
    } else {
        "bearer"
    }
}

fn first_write_price(v: &Value) -> Option<f64> {
    if let Some(n) = v.as_f64() {
        return Some(n);
    }
    v.as_object()
        .and_then(|o| o.values().find_map(Value::as_f64))
}

fn decode_cost(v: Option<&Value>, today: &str) -> ModelCost {
    let mut cost = ModelCost::default();
    let Some(obj) = v.and_then(Value::as_object) else {
        return cost;
    };
    let mut saw_priced_field = false;
    let has_non_zero_other = |key: &str| -> bool {
        obj.get(key)
            .and_then(Value::as_object)
            .is_some_and(|o| {
                o.get("price").and_then(Value::as_f64).unwrap_or(0.0) > 0.0
                    || o.get("input")
                        .and_then(Value::as_object)
                        .and_then(|i| i.get("price"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        > 0.0
                    || o.get("output")
                        .and_then(Value::as_object)
                        .and_then(|i| i.get("price"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0)
                        > 0.0
            })
    };
    if has_non_zero_other("image")
        || has_non_zero_other("video")
        || has_non_zero_other("web_search")
    {
        cost.has_other_modality_cost = true;
    }
    if let Some(text) = obj.get("text").and_then(Value::as_object) {
        if let Some(inp) = text.get("input").and_then(Value::as_object) {
            if inp.get("price").and_then(Value::as_f64).is_some() {
                saw_priced_field = true;
            }
            cost.input = inp.get("price").and_then(Value::as_f64).unwrap_or(0.0);
            cost.input_unit = inp.get("unit").and_then(Value::as_str).map(String::from);
            if let Some(cache) = inp.get("cache").and_then(Value::as_object) {
                cost.cache.read = cache.get("read").and_then(Value::as_f64);
                cost.cache.write = cache
                    .get("write")
                    .and_then(first_write_price)
                    .or_else(|| {
                        cache
                            .get("explicit")
                            .and_then(Value::as_object)
                            .and_then(|e| e.get("write"))
                            .and_then(first_write_price)
                    });
                cost.cache.storage = cache.get("storage").and_then(Value::as_f64);
            }
            if let Some(ovs) = inp.get("overrides").and_then(Value::as_array) {
                for ov in ovs {
                    let Some(when) = ov.get("when").and_then(Value::as_object) else { continue };
                    let Some(ctx) = when.get("context").and_then(Value::as_object) else { continue };
                    if when.len() != 1 {
                        continue;
                    }
                    let size = ctx
                        .get("gt")
                        .or_else(|| ctx.get("gte"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0) as u64;
                    if size == 0 {
                        continue;
                    }
                    let entry = CostTierOverride {
                        min_context: size,
                        input: ov.get("price").and_then(Value::as_f64),
                        output: None,
                        cache_read: ov.get("cache").and_then(|c| c.get("read")).and_then(Value::as_f64),
                        cache_write: ov.get("cache").and_then(|c| c.get("write")).and_then(first_write_price),
                    };
                    cost.tiers.push(entry);
                }
            }
        }
        if let Some(outp) = text.get("output").and_then(Value::as_object) {
            if outp.get("price").and_then(Value::as_f64).is_some() {
                saw_priced_field = true;
            }
            cost.output = outp.get("price").and_then(Value::as_f64).unwrap_or(0.0);
            cost.output_unit = outp.get("unit").and_then(Value::as_str).map(String::from);
            cost.reasoning = outp.get("reasoning").and_then(Value::as_f64);
            if let Some(ovs) = outp.get("overrides").and_then(Value::as_array) {
                for ov in ovs {
                    let Some(when) = ov.get("when").and_then(Value::as_object) else { continue };
                    let Some(ctx) = when.get("context").and_then(Value::as_object) else { continue };
                    if when.len() != 1 {
                        continue;
                    }
                    let size = ctx
                        .get("gt")
                        .or_else(|| ctx.get("gte"))
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0) as u64;
                    if size == 0 {
                        continue;
                    }
                    let out_price = ov.get("price").and_then(Value::as_f64);
                    if let Some(existing) = cost.tiers.iter_mut().find(|t| t.min_context == size) {
                        existing.output = out_price;
                    } else {
                        cost.tiers.push(CostTierOverride {
                            min_context: size,
                            output: out_price,
                            ..Default::default()
                        });
                    }
                }
            }
        }
    }
    if let Some(aud) = obj.get("audio").and_then(Value::as_object) {
        if let Some(ai) = aud.get("input").and_then(Value::as_object) {
            if ai.get("price").and_then(Value::as_f64).is_some() {
                saw_priced_field = true;
            }
            cost.audio_input = ai.get("price").and_then(Value::as_f64);
            cost.audio_input_unit = ai.get("unit").and_then(Value::as_str).map(String::from);
        }
        if let Some(ao) = aud.get("output").and_then(Value::as_object) {
            if ao.get("price").and_then(Value::as_f64).is_some() {
                saw_priced_field = true;
            }
            cost.audio_output = ao.get("price").and_then(Value::as_f64);
            cost.audio_output_unit = ao.get("unit").and_then(Value::as_str).map(String::from);
        }
    }
    if let Some(mults) = obj.get("multipliers").and_then(Value::as_array) {
        for m in mults {
            let Some(when) = m.get("when").and_then(Value::as_object) else { continue };
            let factor = m
                .get("factor")
                .and_then(Value::as_f64)
                .or_else(|| {
                    m.get("factor")
                        .and_then(Value::as_object)
                        .and_then(|o| o.get("text"))
                        .and_then(Value::as_f64)
                })
                .unwrap_or(1.0);
            let tier = when
                .get("service_tier")
                .and_then(|st| st.get("equals"))
                .and_then(Value::as_str)
                .map(String::from);
            let date_obj = when.get("date").and_then(Value::as_object);
            if let Some(d) = date_obj {
                let dc = DateCostCase {
                    lt: d.get("lt").and_then(Value::as_str).map(String::from),
                    lte: d.get("lte").and_then(Value::as_str).map(String::from),
                    gt: d.get("gt").and_then(Value::as_str).map(String::from),
                    gte: d.get("gte").and_then(Value::as_str).map(String::from),
                    service_tier: tier.clone(),
                    factor,
                };
                if tier.is_none() && factor < 1.0 && date_matches(&dc, today) {
                    if let Some(until) = dc.lt.clone().or_else(|| dc.lte.clone()) {
                        cost.promotion = Some(PromotionInfo { factor, until });
                    }
                }
                cost.date_multipliers.push(dc);
            } else if let Some(t) = tier {
                cost.service_tier_multipliers.insert(t, factor);
            }
        }
    }
    cost.has_explicit_cost = saw_priced_field;
    cost.tiers.sort_by_key(|t| t.min_context);
    cost
}

fn date_matches(d: &DateCostCase, today: &str) -> bool {
    d.lt.as_deref().is_none_or(|x| today < x)
        && d.lte.as_deref().is_none_or(|x| today <= x)
        && d.gt.as_deref().is_none_or(|x| today > x)
        && d.gte.as_deref().is_none_or(|x| today >= x)
}

fn decode_reasoning(v: Option<&Value>) -> ReasoningSpec {
    let Some(obj) = v.and_then(Value::as_object) else {
        return ReasoningSpec::default();
    };
    let supported = obj.get("supported").and_then(Value::as_bool).unwrap_or(false);
    if !supported {
        return ReasoningSpec::default();
    }
    ReasoningSpec {
        supported: true,
        toggle: obj.get("toggle").and_then(Value::as_bool),
        effort: obj
            .get("effort")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect()),
        budget: obj.get("budget").and_then(Value::as_object).map(|b| ReasoningBudget {
            min: b.get("min").and_then(Value::as_f64),
            max: b.get("max").and_then(Value::as_f64),
        }),
        default: obj.get("default").cloned(),
    }
}

fn decode_model(provider_id: &str, key: &str, val: &Value, today: &str) -> Option<CatalogModel> {
    let obj = val.as_object()?;
    let id = obj.get("id").and_then(Value::as_str).unwrap_or(key).to_string();
    let name = obj.get("name").and_then(Value::as_str).unwrap_or(&id).to_string();
    let model_type = obj
        .get("type")
        .and_then(Value::as_str)
        .and_then(|s| serde_json::from_value::<ModelType>(Value::String(s.to_string())).ok())
        .unwrap_or(ModelType::Chat);
    let status = match obj.get("status").and_then(Value::as_str) {
        Some("alpha") => ModelStatus::Alpha,
        Some("beta") => ModelStatus::Beta,
        Some("deprecated") => ModelStatus::Deprecated,
        _ => ModelStatus::Active,
    };
    let release_date = obj
        .get("release_date")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let modalities = obj.get("modalities").and_then(Value::as_object);
    let input_modalities = modalities
        .and_then(|m| m.get("input"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_else(|| vec!["text".into()]);
    let output_modalities = modalities
        .and_then(|m| m.get("output"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_else(|| vec!["text".into()]);
    let caps = obj.get("capabilities").and_then(Value::as_object);
    let tools_supported = caps
        .and_then(|c| c.get("tools"))
        .and_then(Value::as_object)
        .and_then(|t| t.get("supported"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let temperature = caps.and_then(|c| c.get("temperature")).and_then(Value::as_bool);
    let model_reasoning = decode_reasoning(caps.and_then(|c| c.get("reasoning")));
    let service_tiers: Vec<String> = caps
        .and_then(|c| c.get("service_tier"))
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
        .unwrap_or_default();

    let limit_obj = obj.get("limit").and_then(Value::as_object);
    let limit = ModelLimits {
        context: limit_obj.and_then(|l| l.get("context")).and_then(Value::as_u64).unwrap_or(0),
        input: limit_obj.and_then(|l| l.get("input")).and_then(Value::as_u64),
        output: limit_obj.and_then(|l| l.get("output")).and_then(Value::as_u64).unwrap_or(0),
    };
    let cost = decode_cost(obj.get("cost"), today);

    let mut apis = Vec::new();
    if let Some(api_map) = obj.get("api").and_then(Value::as_object) {
        for (proto, entry) in api_map {
            let Some(eo) = entry.as_object() else { continue };
            let comp = eo.get("compatibility").and_then(Value::as_object);
            let e_caps = eo.get("capabilities").and_then(Value::as_object);
            let sdk = eo.get("sdk").and_then(Value::as_object);
            apis.push(ApiEndpoint {
                protocol: proto.clone(),
                base_url: eo.get("base_url").and_then(Value::as_str).filter(|s| !s.is_empty()).map(String::from),
                path: eo.get("path").and_then(Value::as_str).map(String::from),
                sdk_aisdk: sdk.and_then(|s| s.get("aisdk")).and_then(Value::as_str).map(String::from),
                sdk_opencodeai: sdk.and_then(|s| s.get("opencodeai")).and_then(Value::as_str).map(String::from),
                compatibility: ApiCompat {
                    reasoning_field: comp.and_then(|c| c.get("reasoning_field")).and_then(Value::as_str).map(String::from),
                    max_tokens_field: comp.and_then(|c| c.get("max_tokens_field")).and_then(Value::as_str).map(String::from),
                    media_input: comp.and_then(|c| c.get("media_input")).and_then(Value::as_str).map(String::from),
                    supports_effort_updates: e_caps.and_then(|c| c.get("effort_updates")).and_then(Value::as_bool),
                    supports_system_updates: e_caps.and_then(|c| c.get("system_updates")).and_then(Value::as_bool),
                },
                reasoning: e_caps.and_then(|c| c.get("reasoning")).map(|r| decode_reasoning(Some(r))),
            });
        }
    }
    let recommended_api = obj
        .get("recommended_api")
        .and_then(Value::as_str)
        .map(String::from);

    let active_proto = recommended_api
        .as_deref()
        .or_else(|| apis.first().map(|a| a.protocol.as_str()))
        .unwrap_or("chat-completions");
    let eff_reasoning = apis
        .iter()
        .find(|a| a.protocol == active_proto)
        .and_then(|a| a.reasoning.as_ref())
        .unwrap_or(&model_reasoning);
    let variants = resolve_variants(provider_id, active_proto, &id, eff_reasoning, limit.output);
    let default_variant = pick_default_variant(eff_reasoning, &variants);

    let mut tiers_sorted = service_tiers.clone();
    tiers_sorted.sort_by_key(|t| TIER_ORDER.iter().position(|x| x == t).unwrap_or(TIER_ORDER.len()));
    let speeds = tiers_sorted
        .iter()
        .map(|t| {
            let speed_id = if t == "priority" && !tiers_sorted.iter().any(|x| x == "fast") {
                "fast".to_string()
            } else {
                t.clone()
            };
            let title = {
                let mut ch = speed_id.chars();
                match ch.next() {
                    Some(c) => format!("{}{}", c.to_ascii_uppercase(), ch.as_str()),
                    None => speed_id.clone(),
                }
            };
            SpeedTierInfo {
                id: speed_id,
                base_model_id: id.clone(),
                name: format!("{name} {title}"),
                faster: !SLOWER_TIERS.contains(&t.as_str()),
                service_tier: t.clone(),
                cost_factor: cost.service_tier_multipliers.get(t).copied().unwrap_or(1.0),
            }
        })
        .collect();

    Some(CatalogModel {
        id,
        provider_id: provider_id.to_string(),
        canonical_id: obj.get("canonical_id").and_then(Value::as_str).map(String::from),
        model_type,
        name,
        description: obj.get("description").and_then(Value::as_str).map(String::from),
        family: obj.get("family").and_then(Value::as_str).map(String::from),
        release_date,
        status,
        input_modalities,
        output_modalities,
        tools_supported,
        temperature,
        reasoning: model_reasoning,
        service_tiers,
        limit,
        cost,
        apis,
        recommended_api,
        variants,
        default_variant,
        speeds,
        is_custom: false,
    })
}

fn most_common<'a>(iter: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut counts: HashMap<&'a str, usize> = HashMap::new();
    for v in iter {
        if !v.is_empty() {
            *counts.entry(v).or_insert(0) += 1;
        }
    }
    counts
        .into_iter()
        .max_by_key(|(_, c)| *c)
        .map(|(k, _)| k.to_string())
}

/// Resiliently decode a raw models.dev v2 JSON payload (skips corrupt models instead of failing).
pub fn parse_v2_catalog_json(
    raw: &[u8],
    source_url: &str,
    etag: Option<String>,
    from_cache: bool,
) -> Result<CatalogSnapshot, String> {
    let root: Value = serde_json::from_slice(raw).map_err(|e| format!("catalog JSON invalid: {e}"))?;
    let Some(obj) = root.as_object() else {
        return Err("catalog root is not a JSON object".into());
    };
    let digest = hex::encode(Sha256::digest(raw));
    let today = utc_today_iso();
    let mut providers = BTreeMap::new();
    let mut type_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut total_models = 0usize;
    let mut skipped = 0usize;

    for (pid, pval) in obj {
        let Some(po) = pval.as_object() else { continue };
        let id = po.get("id").and_then(Value::as_str).unwrap_or(pid).to_string();
        let name = po.get("name").and_then(Value::as_str).unwrap_or(&id).to_string();
        let env: Vec<String> = po
            .get("env")
            .and_then(Value::as_array)
            .map(|a| a.iter().filter_map(Value::as_str).map(String::from).collect())
            .unwrap_or_default();
        let doc = po.get("doc").and_then(Value::as_str).map(String::from);
        let mut models = Vec::new();
        let mut types_set = HashSet::new();

        if let Some(mmap) = po.get("models").and_then(Value::as_object) {
            for (mkey, mval) in mmap {
                match decode_model(&id, mkey, mval, &today) {
                    Some(m) => {
                        types_set.insert(m.model_type.as_str().to_string());
                        *type_counts.entry(m.model_type.as_str().to_string()).or_insert(0) += 1;
                        total_models += 1;
                        models.push(m);
                    }
                    None => skipped += 1,
                }
            }
        }
        models.sort_by(compare_newest_first);
        let default_base_url = most_common(
            models
                .iter()
                .flat_map(|m| m.apis.iter().filter_map(|a| a.base_url.as_deref())),
        );
        let primary_protocol = most_common(
            models
                .iter()
                .filter_map(|m| m.recommended_api.as_deref().or_else(|| m.apis.first().map(|a| a.protocol.as_str()))),
        );
        let mut model_types: Vec<String> = types_set.into_iter().collect();
        model_types.sort();
        let is_local = is_local_provider_id(&id);
        let is_subscription = matches!(id.as_str(), "openai-codex" | "openai-chatgpt" | "google-ai-plan");

        providers.insert(
            id.clone(),
            CatalogProvider {
                featured_rank: featured_rank_for(&id),
                setup_fields: setup_fields_for(&id),
                auth_modes: auth_modes_for(&id),
                model_count: models.len(),
                model_types,
                default_base_url,
                primary_protocol,
                is_local,
                is_custom: false,
                is_subscription,
                env,
                doc,
                id,
                name,
                models,
            },
        );
    }

    if providers.is_empty() {
        return Err("decoded catalog had zero providers".into());
    }

    Ok(CatalogSnapshot {
        meta: CatalogMeta {
            schema_version: CACHE_SCHEMA_VERSION,
            source_url: source_url.to_string(),
            updated_at_epoch: unix_now(),
            sha256: digest,
            etag,
            provider_count: providers.len(),
            model_count: total_models,
            type_counts,
            from_cache,
            last_refresh_error: None,
        },
        providers,
        skipped_models: skipped,
    })
}

// ── Ordering & Alias Collapse (ported from opencode-pickers/src/order.rs) ──

fn strip_snapshot_suffix(s: &str) -> Option<&str> {
    if let Some(h) = s.strip_suffix("-latest").filter(|x| !x.is_empty()) {
        return Some(h);
    }
    let b = s.as_bytes();
    let is_d = |sl: &[u8]| !sl.is_empty() && sl.iter().all(u8::is_ascii_digit);
    if b.len() > 11 && b[b.len() - 11] == b'-' && is_d(&b[b.len() - 10..b.len() - 6]) && b[b.len() - 6] == b'-' && is_d(&b[b.len() - 5..b.len() - 3]) && b[b.len() - 3] == b'-' && is_d(&b[b.len() - 2..]) {
        return s.get(..b.len() - 11);
    }
    if b.len() > 9 && b[b.len() - 9] == b'-' && is_d(&b[b.len() - 8..]) {
        return s.get(..b.len() - 9);
    }
    None
}

pub fn speed_tier_of_id(id: &str) -> &'static str {
    const SUFFIXES: &[(&str, &str)] = &[
        ("-ultrafast", "ultrafast"),
        ("-ultra-fast", "ultrafast"),
        ("-fast", "fast"),
        (":fast", "fast"),
        ("-priority", "priority"),
        ("-flex", "flex"),
        ("-standby", "standby"),
    ];
    let mut stem = id.rsplit('/').next().unwrap_or(id);
    while let Some(next) = strip_snapshot_suffix(stem) {
        stem = next;
    }
    let low = stem.to_ascii_lowercase();
    for &(suf, tier) in SUFFIXES {
        if low.ends_with(suf) && low.len() > suf.len() {
            return tier;
        }
    }
    ""
}

/// Compare two models newest-first: release_date descending, then natural version-descending name.
pub fn compare_newest_first(a: &CatalogModel, b: &CatalogModel) -> std::cmp::Ordering {
    if a.release_date != b.release_date {
        return b.release_date.cmp(&a.release_date);
    }
    b.name.to_ascii_lowercase().cmp(&a.name.to_ascii_lowercase())
}

/// Collapse duplicate model aliases sharing `(provider_id, name, speed_tier)`, keeping preferred rows.
pub fn collapse_aliases(
    models: Vec<CatalogModel>,
    current_key: Option<&str>,
    favorites: &HashSet<String>,
    recents: &[String],
) -> Vec<CatalogModel> {
    let rank = |m: &CatalogModel| -> u8 {
        let k = m.key();
        if current_key == Some(k.as_str()) {
            3
        } else if favorites.contains(&k) {
            2
        } else if recents.iter().any(|r| r == &k) {
            1
        } else {
            0
        }
    };
    let mut kept: Vec<CatalogModel> = Vec::new();
    let mut index: HashMap<(String, String, &'static str), usize> = HashMap::new();
    for m in models {
        let k = (m.provider_id.clone(), m.name.clone(), speed_tier_of_id(&m.id));
        if let Some(&idx) = index.get(&k) {
            if rank(&m) > rank(&kept[idx]) {
                kept[idx] = m;
            }
        } else {
            index.insert(k, kept.len());
            kept.push(m);
        }
    }
    kept
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct DiskCacheMeta {
    schema_version: u32,
    source_url: String,
    updated_at_epoch: u64,
    sha256: String,
    etag: Option<String>,
}

/// Thread-safe models.dev v2 catalog store with bundled offline floor + ETag/304 disk refresh.
pub struct CatalogStore {
    cache_gz_path: PathBuf,
    cache_meta_path: PathBuf,
    source_url: String,
    snap: RwLock<Arc<CatalogSnapshot>>,
}

fn recompute_catalog_counts(snap: &mut CatalogSnapshot) {
    let mut type_counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut model_count = 0usize;
    for p in snap.providers.values() {
        model_count += p.models.len();
        for m in &p.models {
            *type_counts
                .entry(m.model_type.as_str().to_string())
                .or_insert(0) += 1;
        }
    }
    snap.meta.provider_count = snap.providers.len();
    snap.meta.model_count = model_count;
    snap.meta.type_counts = type_counts;
}

/// Preserve built-in voice-overlay providers if upstream doesn't list them yet.
fn apply_voice_overlay(snap: &mut CatalogSnapshot) {
    let Some(bundled) = gunzip_bytes(BUNDLED_CATALOG_GZ)
        .ok()
        .and_then(|b| parse_v2_catalog_json(&b, "bundled", None, false).ok())
    else {
        return;
    };
    let mut inserted = false;
    for pid in ["deepgram", "soniox", "assemblyai", "cartesia", "ollama"] {
        if !snap.providers.contains_key(pid) {
            if let Some(p) = bundled.providers.get(pid) {
                snap.providers.insert(pid.to_string(), p.clone());
                inserted = true;
            }
        }
    }
    if inserted {
        recompute_catalog_counts(snap);
    }
}

impl CatalogStore {
    pub fn open(data_dir: &Path, source_url: Option<String>) -> Self {
        let cache_gz_path = data_dir.join("models-dev-cache.json.gz");
        let cache_meta_path = data_dir.join("models-dev-meta.json");
        let url = source_url
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| DEFAULT_MODELS_DEV_URL.to_string());

        let loaded = Self::try_load_disk_cache(&cache_gz_path, &cache_meta_path)
            .or_else(|| {
                let raw = gunzip_bytes(BUNDLED_CATALOG_GZ).ok()?;
                parse_v2_catalog_json(&raw, "bundled://models-dev.v2.json.gz", None, false).ok()
            })
            .expect("bundled models-dev.v2.json.gz must decode cleanly");

        Self {
            cache_gz_path,
            cache_meta_path,
            source_url: url,
            snap: RwLock::new(Arc::new(loaded)),
        }
    }

    fn try_load_disk_cache(gz_path: &Path, meta_path: &Path) -> Option<CatalogSnapshot> {
        let meta_txt = std::fs::read_to_string(meta_path).ok()?;
        let meta: DiskCacheMeta = serde_json::from_str(&meta_txt).ok()?;
        if meta.schema_version != CACHE_SCHEMA_VERSION {
            return None;
        }
        let gz = std::fs::read(gz_path).ok()?;
        let raw = gunzip_bytes(&gz).ok()?;
        let mut snap = parse_v2_catalog_json(&raw, &meta.source_url, meta.etag, true).ok()?;
        snap.meta.updated_at_epoch = meta.updated_at_epoch;
        apply_voice_overlay(&mut snap);
        Some(snap)
    }

    fn write_disk_meta(&self, meta: &CatalogMeta) -> Result<(), String> {
        if let Some(parent) = self.cache_meta_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let disk = DiskCacheMeta {
            schema_version: CACHE_SCHEMA_VERSION,
            source_url: self.source_url.clone(),
            updated_at_epoch: meta.updated_at_epoch,
            sha256: meta.sha256.clone(),
            etag: meta.etag.clone(),
        };
        let tmp_meta = self.cache_meta_path.with_extension("json.tmp");
        std::fs::write(&tmp_meta, serde_json::to_vec_pretty(&disk).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        std::fs::rename(&tmp_meta, &self.cache_meta_path).map_err(|e| e.to_string())?;
        Ok(())
    }

    fn write_disk_cache(&self, raw: &[u8], snap: &CatalogSnapshot) -> Result<(), String> {
        if let Some(parent) = self.cache_gz_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let gz = gzip_bytes(raw)?;
        let tmp_gz = self.cache_gz_path.with_extension("json.gz.tmp");
        std::fs::write(&tmp_gz, gz).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp_gz, &self.cache_gz_path).map_err(|e| e.to_string())?;
        self.write_disk_meta(&snap.meta)
    }

    pub fn snapshot(&self) -> Arc<CatalogSnapshot> {
        self.snap.read().clone()
    }

    pub fn meta(&self) -> CatalogMeta {
        self.snap.read().meta.clone()
    }

    /// Refresh catalog from `source_url` using conditional `If-None-Match` (`304 Not Modified`),
    /// SHA-256 digest dedup, and 2x exponential retry. Never wipes the working snapshot on error.
    pub async fn refresh(&self, http: &reqwest::Client, force: bool) -> Result<(bool, CatalogMeta), String> {
        let (old_etag, old_sha, old_updated) = {
            let s = self.snap.read();
            (s.meta.etag.clone(), s.meta.sha256.clone(), s.meta.updated_at_epoch)
        };
        if !force && unix_now().saturating_sub(old_updated) < DEFAULT_REFRESH_TTL.as_secs() {
            return Ok((false, self.meta()));
        }

        let mut last_err = String::new();
        let mut fetched: Option<(reqwest::StatusCode, Option<String>, Vec<u8>)> = None;
        for attempt in 0..3 {
            let mut req = http
                .get(&self.source_url)
                .header("User-Agent", concat!("SeaVoice/", env!("CARGO_PKG_VERSION")))
                .header(reqwest::header::ACCEPT_ENCODING, "gzip")
                .timeout(Duration::from_secs(45));
            if !force {
                if let Some(et) = old_etag.as_deref() {
                    req = req.header("If-None-Match", et);
                }
            }
            match req.send().await {
                Ok(resp) => {
                    let status = resp.status();
                    if status == reqwest::StatusCode::NOT_MODIFIED || !status.is_success() {
                        fetched = Some((status, None, Vec::new()));
                        break;
                    }
                    let etag = resp
                        .headers()
                        .get(reqwest::header::ETAG)
                        .and_then(|v| v.to_str().ok())
                        .map(String::from);
                    let ce = resp
                        .headers()
                        .get(reqwest::header::CONTENT_ENCODING)
                        .and_then(|v| v.to_str().ok())
                        .map(String::from);
                    match resp.bytes().await {
                        Ok(bytes) => match decode_catalog_bytes(&bytes, ce.as_deref()) {
                            Ok(decoded) => {
                                fetched = Some((status, etag, decoded));
                                break;
                            }
                            Err(e) => {
                                last_err = e;
                                break;
                            }
                        },
                        Err(e) => {
                            last_err = format_error_chain(&e);
                            if attempt < 2 {
                                tokio::time::sleep(Duration::from_millis(250 * (1 << attempt))).await;
                            }
                        }
                    }
                }
                Err(e) => {
                    last_err = format_error_chain(&e);
                    if attempt < 2 {
                        tokio::time::sleep(Duration::from_millis(250 * (1 << attempt))).await;
                    }
                }
            }
        }
        let Some((status, etag, raw)) = fetched else {
            self.set_last_error(Some(last_err.clone()));
            return Err(last_err);
        };
        if status == reqwest::StatusCode::NOT_MODIFIED {
            let mut next = (*self.snapshot()).clone();
            next.meta.updated_at_epoch = unix_now();
            next.meta.last_refresh_error = None;
            if let Err(e) = self.write_disk_meta(&next.meta) {
                tracing::warn!("failed to persist models.dev catalog metadata: {e}");
            }
            let meta = next.meta.clone();
            *self.snap.write() = Arc::new(next);
            return Ok((false, meta));
        }
        if !status.is_success() {
            let msg = format!("models.dev HTTP {status}");
            self.set_last_error(Some(msg.clone()));
            return Err(msg);
        }
        let sha = hex::encode(Sha256::digest(&raw));
        if !force && sha == old_sha {
            let mut next = (*self.snapshot()).clone();
            next.meta.updated_at_epoch = unix_now();
            next.meta.etag = etag.or(next.meta.etag);
            next.meta.last_refresh_error = None;
            if let Err(e) = self.write_disk_cache(&raw, &next) {
                tracing::warn!("failed to persist models.dev catalog cache: {e}");
            }
            let meta = next.meta.clone();
            *self.snap.write() = Arc::new(next);
            return Ok((false, meta));
        }

        let mut parsed = match parse_v2_catalog_json(&raw, &self.source_url, etag, false) {
            Ok(p) => p,
            Err(e) => {
                self.set_last_error(Some(e.clone()));
                return Err(e);
            }
        };
        apply_voice_overlay(&mut parsed);
        if let Err(e) = self.write_disk_cache(&raw, &parsed) {
            tracing::warn!("failed to persist models.dev catalog cache: {e}");
        }
        let meta = parsed.meta.clone();
        *self.snap.write() = Arc::new(parsed);
        Ok((true, meta))
    }

    fn set_last_error(&self, err: Option<String>) {
        let mut next = (*self.snapshot()).clone();
        next.meta.last_refresh_error = err;
        *self.snap.write() = Arc::new(next);
    }

    pub fn get_provider(&self, id: &str) -> Option<CatalogProvider> {
        let canon = canonical_provider_alias(id);
        self.snap.read().providers.get(&canon).cloned()
    }

    pub fn get_model(&self, provider_id: &str, model_id: &str) -> Option<CatalogModel> {
        let canon = canonical_provider_alias(provider_id);
        self.snap
            .read()
            .providers
            .get(&canon)?
            .models
            .iter()
            .find(|m| m.id == model_id)
            .cloned()
    }

    /// OpenCode-style automatic small/cheap/fast model selector for Lookup, Chapters & Summary.
    pub fn small_model(&self, provider_id: &str) -> Option<CatalogModel> {
        let canon = canonical_provider_alias(provider_id);
        let s = self.snap.read();
        let p = s.providers.get(&canon)?;
        let active: Vec<&CatalogModel> = p
            .models
            .iter()
            .filter(|m| m.model_type == ModelType::Chat && m.status != ModelStatus::Deprecated)
            .collect();
        let preferred_fams = ["gemini-flash-lite", "gpt-5-mini", "gpt-4o-mini", "claude-haiku", "gemini-flash", "deepseek-flash"];
        for fam in preferred_fams {
            if let Some(m) = active.iter().find(|m| {
                m.family.as_deref().is_some_and(|f| f.contains(fam)) || m.id.contains(fam)
            }) {
                return Some((*m).clone());
            }
        }
        active
            .into_iter()
            .min_by(|a, b| a.cost.input.total_cmp(&b.cost.input))
            .cloned()
    }

    /// Resolve a default model ID for `provider_id` & `model_type` (replaces hardcoded `"deepseek-flash"`!).
    pub fn default_model_for(&self, provider_id: &str, model_type: ModelType) -> Option<String> {
        let canon = canonical_provider_alias(provider_id);
        let s = self.snap.read();
        let p = s.providers.get(&canon)?;
        let mut cands: Vec<&CatalogModel> = p
            .models
            .iter()
            .filter(|m| m.model_type == model_type && m.status != ModelStatus::Deprecated)
            .collect();
        if cands.is_empty() {
            return None;
        }
        if model_type == ModelType::Chat {
            cands.sort_by(|a, b| {
                let a_fast = a.id.contains("flash") || a.id.contains("mini") || a.id.contains("haiku") || a.id.contains("turbo");
                let b_fast = b.id.contains("flash") || b.id.contains("mini") || b.id.contains("haiku") || b.id.contains("turbo");
                b_fast.cmp(&a_fast).then_with(|| compare_newest_first(a, b))
            });
        } else {
            cands.sort_by(|a, b| compare_newest_first(a, b));
        }
        Some(cands[0].id.clone())
    }

    /// Resolve exact wire execution route (`protocol`, `base_url`, `compat`, `temperature`, `auth_mode`).
    #[allow(clippy::too_many_arguments)]
    pub fn resolve_route(
        &self,
        provider_id: &str,
        model_id: &str,
        preferred_protocols: &[&str],
        base_url_override: Option<&str>,
        auth_header_override: Option<&str>,
        setup_vars: &BTreeMap<String, String>,
        extra_headers: BTreeMap<String, String>,
        variant: Option<String>,
        service_tier: Option<String>,
    ) -> Result<RouteSpec, String> {
        let canon = canonical_provider_alias(provider_id);
        let snap = self.snap.read();
        let prov = snap.providers.get(&canon);
        let model = prov.and_then(|p| p.models.iter().find(|m| m.id == model_id));

        let endpoint = model.and_then(|m| m.preferred_api(preferred_protocols));
        let protocol = endpoint
            .map(|e| e.protocol.clone())
            .or_else(|| prov.and_then(|p| p.primary_protocol.clone()))
            .unwrap_or_else(|| "chat-completions".into());
        let raw_base = base_url_override
            .filter(|s| !s.trim().is_empty())
            .map(String::from)
            .or_else(|| endpoint.and_then(|e| e.base_url.clone()))
            .or_else(|| prov.and_then(|p| p.default_base_url.clone()))
            .ok_or_else(|| format!("No API base_url known for provider '{canon}' / model '{model_id}'. Configure a Base URL first."))?;

        let (base_url, unresolved_vars) = resolve_url_templates(&raw_base, setup_vars);
        let auth_header_mode = auth_header_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| default_auth_header_mode(&canon, &protocol))
            .to_string();

        Ok(RouteSpec {
            provider_id: canon,
            model_id: model_id.to_string(),
            path: endpoint.and_then(|e| e.path.clone()),
            compat: endpoint.map(|e| e.compatibility.clone()).unwrap_or_default(),
            temperature_allowed: model.and_then(|m| m.temperature).unwrap_or(true),
            reasoning: endpoint
                .and_then(|e| e.reasoning.clone())
                .or_else(|| model.map(|m| m.reasoning.clone()))
                .unwrap_or_default(),
            protocol,
            base_url,
            variant,
            service_tier,
            auth_header_mode,
            extra_headers,
            extra_body: Default::default(),
            unresolved_vars,
        })
    }

    /// List provider summaries matching tokenized search / modality filters.
    pub fn list_providers(&self, query: &str, modality: Option<ModelType>, include_subscriptions: bool) -> Vec<ProviderSummary> {
        let toks: Vec<String> = query
            .trim()
            .to_ascii_lowercase()
            .split_whitespace()
            .map(String::from)
            .collect();
        let snap = self.snap.read();
        let mut out: Vec<ProviderSummary> = snap
            .providers
            .values()
            .filter(|p| include_subscriptions || !p.is_subscription)
            .filter(|p| match modality {
                Some(mt) => p.model_types.iter().any(|t| t == mt.as_str()),
                None => true,
            })
            .filter(|p| {
                toks.is_empty() || {
                    let hay = format!("{} {} {}", p.id, p.name, p.env.join(" ")).to_ascii_lowercase();
                    toks.iter().all(|t| hay.contains(t))
                }
            })
            .map(ProviderSummary::from)
            .collect();
        out.sort_by(|a, b| match (a.featured_rank, b.featured_rank) {
            (Some(x), Some(y)) => x.cmp(&y),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => b.model_count.cmp(&a.model_count).then_with(|| a.name.cmp(&b.name)),
        });
        out
    }

    /// Search models across one provider (or entire 11,957+ catalog).
    #[allow(clippy::too_many_arguments)]
    pub fn search_models(
        &self,
        provider_id: Option<&str>,
        query: &str,
        model_type: Option<ModelType>,
        free_only: bool,
        include_deprecated: bool,
        voice_default_only: bool,
        limit: usize,
        offset: usize,
    ) -> (usize, Vec<CatalogModel>) {
        self.search_models_filtered(
            provider_id,
            query,
            model_type,
            free_only,
            include_deprecated,
            voice_default_only,
            limit,
            offset,
            &|_, _| true,
        )
    }

    /// Search models with an additional per-(model, provider) filter applied before
    /// sorting, totals and pagination.
    #[allow(clippy::too_many_arguments)]
    pub fn search_models_filtered(
        &self,
        provider_id: Option<&str>,
        query: &str,
        model_type: Option<ModelType>,
        free_only: bool,
        include_deprecated: bool,
        voice_default_only: bool,
        limit: usize,
        offset: usize,
        filter: &dyn Fn(&CatalogModel, &CatalogProvider) -> bool,
    ) -> (usize, Vec<CatalogModel>) {
        let toks: Vec<String> = query
            .trim()
            .to_ascii_lowercase()
            .split_whitespace()
            .map(String::from)
            .collect();
        let snap = self.snap.read();
        let mut hits: Vec<CatalogModel> = Vec::new();
        let iter: Box<dyn Iterator<Item = &CatalogProvider>> = match provider_id {
            Some(pid) => {
                let canon = canonical_provider_alias(pid);
                Box::new(snap.providers.get(&canon).into_iter())
            }
            None => Box::new(snap.providers.values().filter(|p| !p.is_subscription)),
        };
        for p in iter {
            for m in &p.models {
                if !include_deprecated && m.status == ModelStatus::Deprecated {
                    continue;
                }
                if let Some(mt) = model_type {
                    if m.model_type != mt {
                        continue;
                    }
                } else if voice_default_only && !m.model_type.is_voice_or_live_default() {
                    continue;
                }
                if free_only && !m.is_free() {
                    continue;
                }
                if !toks.is_empty() {
                    let hay = format!(
                        "{} {} {} {} {}",
                        m.id,
                        m.name,
                        m.family.as_deref().unwrap_or(""),
                        p.id,
                        p.name
                    )
                    .to_ascii_lowercase();
                    if !toks.iter().all(|t| hay.contains(t)) {
                        continue;
                    }
                }
                if !filter(m, p) {
                    continue;
                }
                hits.push(m.clone());
            }
        }
        hits.sort_by(compare_newest_first);
        let total = hits.len();
        let page = hits.into_iter().skip(offset).take(limit.max(1).min(500)).collect();
        (total, page)
    }

    /// Merge an authoritative live `GET /models` response for a connected provider:
    /// - Preserves rich `models.dev` metadata (cost, variants, limits) for models still present.
    /// - Adds newly published models not yet in `models.dev` (with `has_explicit_cost: false`).
    /// - Marks omitted existing models as `ModelStatus::Deprecated` (guarded against partial/paginated
    ///   endpoints by requiring `live_models.len() * 2 >= existing_active` or `existing_active <= 20`).
    /// Returns `(added_count, deprecated_count)`.
    pub fn merge_live_provider_models(
        &self,
        provider_id: &str,
        live_models: &[CatalogModel],
    ) -> (usize, usize) {
        if live_models.is_empty() {
            return (0, 0);
        }
        let canon = canonical_provider_alias(provider_id);
        let live_ids: HashSet<&str> = live_models.iter().map(|m| m.id.as_str()).collect();
        let mut next = (*self.snapshot()).clone();
        let Some(provider) = next.providers.get_mut(&canon) else {
            return (0, 0);
        };
        let existing_ids: HashSet<String> = provider.models.iter().map(|m| m.id.clone()).collect();
        let existing_active_chat = provider
            .models
            .iter()
            .filter(|m| m.model_type == ModelType::Chat && m.status != ModelStatus::Deprecated)
            .count();
        let can_deprecate_missing =
            existing_active_chat <= 20 || live_ids.len().saturating_mul(2) >= existing_active_chat;

        let mut added = 0usize;
        let mut deprecated = 0usize;
        if can_deprecate_missing {
            for m in &mut provider.models {
                if m.model_type == ModelType::Chat
                    && m.status != ModelStatus::Deprecated
                    && !live_ids.contains(m.id.as_str())
                {
                    m.status = ModelStatus::Deprecated;
                    deprecated += 1;
                }
            }
        }
        for lm in live_models {
            if !existing_ids.contains(&lm.id) {
                provider.models.push(lm.clone());
                added += 1;
            }
        }
        if added > 0 || deprecated > 0 {
            recompute_catalog_counts(&mut next);
            *self.snap.write() = Arc::new(next);
        }
        (added, deprecated)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_full_bundled_models_dev_catalog_and_resolves_routes() {
        let dir = std::env::temp_dir().join(format!("sv-cat-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = CatalogStore::open(&dir, None);
        let meta = store.meta();
        assert!(meta.provider_count >= 335, "got {}", meta.provider_count);
        assert!(meta.model_count >= 11_900, "got {}", meta.model_count);
        assert!(store.get_provider("deepgram").is_some());
        assert!(store.get_provider("soniox").is_some());
        assert!(store.get_provider("assemblyai").is_some());
        assert!(store.get_provider("cartesia").is_some());
        assert!(store.get_provider("ollama").is_some());
        assert!(store.get_provider("moonshot").is_some()); // alias -> moonshotai!

        let route = store
            .resolve_route("openrouter", "google/gemini-2.5-flash", &["chat-completions"], None, None, &BTreeMap::new(), BTreeMap::new(), None, None)
            .unwrap();
        assert!(route.base_url.contains("openrouter.ai"));
        assert!(store.small_model("openai").is_some());
        assert!(store.default_model_for("anthropic", ModelType::Chat).is_some());
        assert!(store.default_model_for("deepgram", ModelType::Transcription).is_some());

        // Resilient decoding ignores corrupt models without killing the catalog.
        let bad = br#"{"good":{"id":"good","name":"Good","env":["K"],"models":{"ok":{"id":"ok","name":"OK","type":"chat","api":{"chat-completions":{"base_url":"https://x.test/v1"}}},"bad":"not-an-object"}}}"#;
        let parsed = parse_v2_catalog_json(bad, "test", None, false).unwrap();
        assert_eq!(parsed.providers["good"].models.len(), 1);
        assert_eq!(parsed.skipped_models, 1);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn merge_live_provider_models_adds_new_and_deprecates_removed() {
        let dir = std::env::temp_dir().join(format!("sv-cat-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let store = CatalogStore::open(&dir, None);
        let groq_before = store.get_provider("groq").expect("groq in catalog");
        let existing_chat: Vec<CatalogModel> = groq_before
            .models
            .iter()
            .filter(|m| m.model_type == ModelType::Chat && m.status != ModelStatus::Deprecated)
            .cloned()
            .collect();
        assert!(existing_chat.len() >= 2);
        let removed_id = existing_chat[0].id.clone();
        let mut live: Vec<CatalogModel> = existing_chat[1..].to_vec();
        let mut brand_new = existing_chat[1].clone();
        brand_new.id = "brand-new-live-model-test".into();
        brand_new.name = "Brand New Live Model".into();
        live.push(brand_new);

        let (added, deprecated) = store.merge_live_provider_models("groq", &live);
        assert_eq!(added, 1);
        assert!(deprecated >= 1);
        assert!(store.get_model("groq", "brand-new-live-model-test").is_some());
        assert_eq!(
            store.get_model("groq", &removed_id).unwrap().status,
            ModelStatus::Deprecated
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn local_provider_ids_are_separated_from_external_hosted_ids() {
        assert!(is_local_provider_id("ollama"));
        assert!(is_local_provider_id("lmstudio"));
        assert!(is_local_provider_id("vllm"));
        assert!(is_local_provider_id("llama.cpp"));
        assert!(is_local_provider_id("atomic-chat"));
        assert!(is_local_provider_id("lynkr"));
        assert!(is_local_provider_id("privatemode-ai"));
        assert!(is_local_provider_id("qvac"));
        assert!(!is_local_provider_id("ollama-cloud"));
        assert!(!is_local_provider_id("openrouter"));
        assert!(!is_local_provider_id("openai"));
    }

    #[test]
    fn collapse_aliases_preserves_speed_tiers_and_favorites() {
        let mk = |id: &str, name: &str| CatalogModel {
            id: id.into(),
            provider_id: "openai".into(),
            canonical_id: None,
            model_type: ModelType::Chat,
            name: name.into(),
            description: None,
            family: None,
            release_date: "2026-01-01".into(),
            status: ModelStatus::Active,
            input_modalities: vec!["text".into()],
            output_modalities: vec!["text".into()],
            tools_supported: true,
            temperature: Some(true),
            reasoning: ReasoningSpec::default(),
            service_tiers: vec![],
            limit: ModelLimits::default(),
            cost: ModelCost::default(),
            apis: vec![],
            recommended_api: None,
            variants: vec![],
            default_variant: None,
            speeds: vec![],
            is_custom: false,
        };
        let mut favs = HashSet::new();
        favs.insert("openai/gpt-5-2026-01-01".into());
        let res = collapse_aliases(
            vec![
                mk("gpt-5", "GPT-5"),
                mk("gpt-5-2026-01-01", "GPT-5"),
                mk("gpt-5-fast", "GPT-5"),
            ],
            None,
            &favs,
            &[],
        );
        assert_eq!(res.len(), 2); // favorite kept for standard, -fast kept separately!
        assert!(res.iter().any(|m| m.id == "gpt-5-2026-01-01"));
        assert!(res.iter().any(|m| m.id == "gpt-5-fast"));
    }

    #[test]
    fn decode_catalog_bytes_handles_plain_and_gzip() {
        let plain = br#"{"openai":{"id":"openai"}}"#;
        assert_eq!(decode_catalog_bytes(plain, None).unwrap(), plain);

        let mut enc = GzEncoder::new(Vec::new(), Compression::fast());
        enc.write_all(plain).unwrap();
        let gz = enc.finish().unwrap();
        assert_eq!(decode_catalog_bytes(&gz, Some("gzip")).unwrap(), plain);
        assert_eq!(decode_catalog_bytes(&gz, None).unwrap(), plain);
        assert!(decode_catalog_bytes(b"\x1f\x8bnot-valid-gzip", Some("gzip")).is_err());
    }
}
