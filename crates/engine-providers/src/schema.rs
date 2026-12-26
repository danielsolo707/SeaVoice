//! Normalized models.dev v2 catalog schema, ref parsing, and alias mapping.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// All model types published by models.dev v2.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ModelType {
    #[default]
    Chat,
    Transcription,
    Speech,
    Realtime,
    Embedding,
    Image,
    Video,
    Decision,
    Reranking,
    Extraction,
    Audio,
    #[serde(other)]
    Other,
}

impl ModelType {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Transcription => "transcription",
            Self::Speech => "speech",
            Self::Realtime => "realtime",
            Self::Embedding => "embedding",
            Self::Image => "image",
            Self::Video => "video",
            Self::Decision => "decision",
            Self::Reranking => "reranking",
            Self::Extraction => "extraction",
            Self::Audio => "audio",
            Self::Other => "other",
        }
    }

    pub fn from_filter(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "chat" | "translation" | "mt" | "text" => Some(Self::Chat),
            "transcription" | "asr" | "stt" => Some(Self::Transcription),
            "speech" | "tts" => Some(Self::Speech),
            "realtime" | "live" => Some(Self::Realtime),
            "embedding" | "embeddings" => Some(Self::Embedding),
            "image" | "vision" => Some(Self::Image),
            "video" => Some(Self::Video),
            "decision" => Some(Self::Decision),
            "reranking" | "rerank" => Some(Self::Reranking),
            "extraction" => Some(Self::Extraction),
            "audio" => Some(Self::Audio),
            _ => None,
        }
    }

    pub fn is_voice_or_live_default(&self) -> bool {
        matches!(
            self,
            Self::Chat | Self::Transcription | Self::Speech | Self::Realtime
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ModelStatus {
    #[default]
    Active,
    Alpha,
    Beta,
    Deprecated,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct ModelRef {
    pub provider_id: String,
    pub model_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub variant: Option<String>,
}

impl ModelRef {
    pub fn new(provider_id: impl Into<String>, model_id: impl Into<String>) -> Self {
        Self {
            provider_id: canonical_provider_alias(&provider_id.into()).to_string(),
            model_id: model_id.into(),
            variant: None,
        }
    }

    pub fn with_variant(mut self, variant: Option<String>) -> Self {
        self.variant = variant.filter(|v| !v.trim().is_empty() && v != "default");
        self
    }

    /// Parse `"provider/model"` or `"provider/model#variant"`.
    pub fn parse(input: &str) -> Option<Self> {
        let trimmed = input.trim();
        let (path, variant) = match trimmed.split_once('#') {
            Some((p, v)) => (p.trim(), Some(v.trim().to_string()).filter(|s| !s.is_empty())),
            None => (trimmed, None),
        };
        let (prov, model) = path.split_once('/')?;
        let prov = prov.trim();
        let model = model.trim();
        if prov.is_empty() || model.is_empty() {
            return None;
        }
        Some(Self {
            provider_id: canonical_provider_alias(prov).to_string(),
            model_id: model.to_string(),
            variant,
        })
    }

    pub fn key(&self) -> String {
        format!("{}/{}", self.provider_id, self.model_id)
    }

    pub fn to_ref_string(&self) -> String {
        match &self.variant {
            Some(v) if !v.is_empty() => format!("{}/{}#{v}", self.provider_id, self.model_id),
            _ => self.key(),
        }
    }
}

/// Normalize legacy SeaVoice provider IDs onto canonical models.dev IDs.
pub fn canonical_provider_alias(id: &str) -> String {
    let low = id.trim().to_ascii_lowercase();
    match low.as_str() {
        "moonshot" => "moonshotai".into(),
        "fireworks" => "fireworks-ai".into(),
        "vercel-ai-gateway" => "vercel".into(),
        _ => id.trim().to_string(),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReasoningSpec {
    #[serde(default)]
    pub supported: bool,
    #[serde(default)]
    pub toggle: Option<bool>,
    #[serde(default)]
    pub effort: Option<Vec<String>>,
    #[serde(default)]
    pub budget: Option<ReasoningBudget>,
    #[serde(default)]
    pub default: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ReasoningBudget {
    #[serde(default)]
    pub min: Option<f64>,
    #[serde(default)]
    pub max: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ApiCompat {
    #[serde(default)]
    pub reasoning_field: Option<String>,
    #[serde(default)]
    pub max_tokens_field: Option<String>,
    #[serde(default)]
    pub media_input: Option<String>,
    #[serde(default)]
    pub supports_effort_updates: Option<bool>,
    #[serde(default)]
    pub supports_system_updates: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ApiEndpoint {
    pub protocol: String,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub path: Option<String>,
    #[serde(default)]
    pub sdk_aisdk: Option<String>,
    #[serde(default)]
    pub sdk_opencodeai: Option<String>,
    #[serde(default)]
    pub compatibility: ApiCompat,
    #[serde(default)]
    pub reasoning: Option<ReasoningSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelLimits {
    #[serde(default)]
    pub context: u64,
    #[serde(default)]
    pub input: Option<u64>,
    #[serde(default)]
    pub output: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CachePrices {
    #[serde(default)]
    pub read: Option<f64>,
    #[serde(default)]
    pub write: Option<f64>,
    #[serde(default)]
    pub storage: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct CostTierOverride {
    #[serde(default)]
    pub min_context: u64,
    #[serde(default)]
    pub input: Option<f64>,
    #[serde(default)]
    pub output: Option<f64>,
    #[serde(default)]
    pub cache_read: Option<f64>,
    #[serde(default)]
    pub cache_write: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DateCostCase {
    #[serde(default)]
    pub lt: Option<String>,
    #[serde(default)]
    pub lte: Option<String>,
    #[serde(default)]
    pub gt: Option<String>,
    #[serde(default)]
    pub gte: Option<String>,
    #[serde(default)]
    pub service_tier: Option<String>,
    #[serde(default)]
    pub factor: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct PromotionInfo {
    pub factor: f64,
    pub until: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelCost {
    /// USD per 1M input text tokens (or unit specified in `input_unit`).
    #[serde(default)]
    pub input: f64,
    /// USD per 1M output text tokens.
    #[serde(default)]
    pub output: f64,
    #[serde(default)]
    pub input_unit: Option<String>,
    #[serde(default)]
    pub output_unit: Option<String>,
    #[serde(default)]
    pub reasoning: Option<f64>,
    #[serde(default)]
    pub cache: CachePrices,
    /// USD per 1M audio tokens or per minute (see `audio_input_unit`).
    #[serde(default)]
    pub audio_input: Option<f64>,
    #[serde(default)]
    pub audio_input_unit: Option<String>,
    #[serde(default)]
    pub audio_output: Option<f64>,
    #[serde(default)]
    pub audio_output_unit: Option<String>,
    #[serde(default)]
    pub tiers: Vec<CostTierOverride>,
    #[serde(default)]
    pub date_multipliers: Vec<DateCostCase>,
    #[serde(default)]
    pub service_tier_multipliers: BTreeMap<String, f64>,
    #[serde(default)]
    pub promotion: Option<PromotionInfo>,
    /// Whether `cost` was explicitly declared in the upstream catalog with no unpriced/other-modality fee.
    #[serde(default)]
    pub has_explicit_cost: bool,
    /// True when the upstream catalog specifies pricing for non-text/non-audio modalities (e.g. image/video/web_search).
    #[serde(default)]
    pub has_other_modality_cost: bool,
}

impl ModelCost {
    pub fn is_free(&self) -> bool {
        if !self.has_explicit_cost || self.has_other_modality_cost {
            return false;
        }
        self.input <= 0.0
            && self.output <= 0.0
            && self.audio_input.unwrap_or(0.0) <= 0.0
            && self.audio_output.unwrap_or(0.0) <= 0.0
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VariantOption {
    pub id: String,
    #[serde(default)]
    pub label: String,
    /// Optional body/setting hint serialized for UI inspection and request shaping.
    #[serde(default)]
    pub body_overlay: BTreeMap<String, Value>,
    #[serde(default)]
    pub reasoning_effort: Option<String>,
    #[serde(default)]
    pub thinking_type: Option<String>,
    #[serde(default)]
    pub thinking_budget: Option<u64>,
    #[serde(default)]
    pub enable_thinking: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SpeedTierInfo {
    pub id: String,
    pub base_model_id: String,
    pub name: String,
    pub faster: bool,
    #[serde(default)]
    pub service_tier: String,
    #[serde(default)]
    pub cost_factor: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogModel {
    pub id: String,
    pub provider_id: String,
    #[serde(default)]
    pub canonical_id: Option<String>,
    pub model_type: ModelType,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub family: Option<String>,
    #[serde(default)]
    pub release_date: String,
    #[serde(default)]
    pub status: ModelStatus,
    #[serde(default)]
    pub input_modalities: Vec<String>,
    #[serde(default)]
    pub output_modalities: Vec<String>,
    #[serde(default)]
    pub tools_supported: bool,
    #[serde(default)]
    pub temperature: Option<bool>,
    #[serde(default)]
    pub reasoning: ReasoningSpec,
    #[serde(default)]
    pub service_tiers: Vec<String>,
    #[serde(default)]
    pub limit: ModelLimits,
    #[serde(default)]
    pub cost: ModelCost,
    #[serde(default)]
    pub apis: Vec<ApiEndpoint>,
    #[serde(default)]
    pub recommended_api: Option<String>,
    #[serde(default)]
    pub variants: Vec<VariantOption>,
    #[serde(default)]
    pub default_variant: Option<String>,
    #[serde(default)]
    pub speeds: Vec<SpeedTierInfo>,
    #[serde(default)]
    pub is_custom: bool,
}

impl CatalogModel {
    pub fn key(&self) -> String {
        format!("{}/{}", self.provider_id, self.id)
    }

    pub fn preferred_api(&self, preferred_protocols: &[&str]) -> Option<&ApiEndpoint> {
        if let Some(rec) = &self.recommended_api {
            if preferred_protocols.contains(&rec.as_str()) {
                if let Some(ep) = self.apis.iter().find(|a| &a.protocol == rec) {
                    return Some(ep);
                }
            }
        }
        for want in preferred_protocols {
            if let Some(ep) = self.apis.iter().find(|a| a.protocol == *want) {
                return Some(ep);
            }
        }
        if let Some(rec) = &self.recommended_api {
            if let Some(ep) = self.apis.iter().find(|a| &a.protocol == rec) {
                return Some(ep);
            }
        }
        self.apis.first()
    }

    pub fn is_free(&self) -> bool {
        self.cost.is_free()
    }

    pub fn supports_audio_input(&self) -> bool {
        self.input_modalities
            .iter()
            .any(|m| m.starts_with("audio"))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderFormField {
    pub key: String,
    pub label: String,
    #[serde(default)]
    pub placeholder: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub default_value: Option<String>,
    #[serde(default)]
    pub options: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogProvider {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub env: Vec<String>,
    #[serde(default)]
    pub doc: Option<String>,
    #[serde(default)]
    pub default_base_url: Option<String>,
    #[serde(default)]
    pub primary_protocol: Option<String>,
    #[serde(default)]
    pub model_types: Vec<String>,
    #[serde(default)]
    pub model_count: usize,
    #[serde(default)]
    pub is_subscription: bool,
    #[serde(default)]
    pub is_local: bool,
    #[serde(default)]
    pub is_custom: bool,
    #[serde(default)]
    pub featured_rank: Option<u16>,
    #[serde(default)]
    pub auth_modes: Vec<String>,
    #[serde(default)]
    pub setup_fields: Vec<ProviderFormField>,
    #[serde(default)]
    pub models: Vec<CatalogModel>,
}

/// Summary view returned to listing endpoints (lightweight — omits full model array).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderSummary {
    pub id: String,
    pub name: String,
    pub env: Vec<String>,
    pub doc: Option<String>,
    pub default_base_url: Option<String>,
    pub primary_protocol: Option<String>,
    pub model_types: Vec<String>,
    pub model_count: usize,
    pub has_free_models: bool,
    pub is_local: bool,
    pub is_custom: bool,
    pub is_subscription: bool,
    pub featured_rank: Option<u16>,
    pub auth_modes: Vec<String>,
    pub setup_fields: Vec<ProviderFormField>,
}

impl From<&CatalogProvider> for ProviderSummary {
    fn from(p: &CatalogProvider) -> Self {
        Self {
            id: p.id.clone(),
            name: p.name.clone(),
            env: p.env.clone(),
            doc: p.doc.clone(),
            default_base_url: p.default_base_url.clone(),
            primary_protocol: p.primary_protocol.clone(),
            model_types: p.model_types.clone(),
            model_count: p.model_count,
            has_free_models: p.models.iter().any(|m| m.is_free() && m.status != ModelStatus::Deprecated),
            is_local: p.is_local,
            is_custom: p.is_custom,
            is_subscription: p.is_subscription,
            featured_rank: p.featured_rank,
            auth_modes: p.auth_modes.clone(),
            setup_fields: p.setup_fields.clone(),
        }
    }
}

/// Resolved execution route for one request.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RouteSpec {
    pub provider_id: String,
    pub model_id: String,
    pub protocol: String,
    pub base_url: String,
    pub path: Option<String>,
    pub compat: ApiCompat,
    pub temperature_allowed: bool,
    pub reasoning: ReasoningSpec,
    pub variant: Option<String>,
    pub service_tier: Option<String>,
    pub auth_header_mode: String, // "bearer" | "x-api-key" | "api-key" | "token" | "x-goog-api-key" | "aws-sigv4" | "none"
    pub extra_headers: BTreeMap<String, String>,
    /// Extra top-level JSON fields merged into outbound text request bodies
    /// (e.g. `{"reasoning": {"effort": "none"}}` for reasoning-capable relays).
    #[serde(default)]
    pub extra_body: BTreeMap<String, Value>,
    pub unresolved_vars: Vec<String>,
}

/// Expand `${ENV_VAR}` placeholders using `setup_vars` first, then process env.
pub fn resolve_url_templates(
    template: &str,
    setup_vars: &BTreeMap<String, String>,
) -> (String, Vec<String>) {
    let mut out = String::with_capacity(template.len());
    let mut unresolved = Vec::new();
    let mut rest = template;
    while let Some(start) = rest.find("${") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find('}') else {
            out.push_str(&rest[start..]);
            return (out, unresolved);
        };
        let var = &after[..end];
        let val = setup_vars
            .get(var)
            .filter(|s| !s.trim().is_empty())
            .cloned()
            .or_else(|| std::env::var(var).ok().filter(|s| !s.trim().is_empty()));
        if let Some(v) = val {
            out.push_str(v.trim());
        } else {
            unresolved.push(var.to_string());
            out.push_str("${");
            out.push_str(var);
            out.push('}');
        }
        rest = &after[end + 1..];
    }
    out.push_str(rest);
    (out, unresolved)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_model_refs_and_aliases() {
        let r = ModelRef::parse("moonshot/kimi-k2#high").unwrap();
        assert_eq!(r.provider_id, "moonshotai");
        assert_eq!(r.model_id, "kimi-k2");
        assert_eq!(r.variant.as_deref(), Some("high"));
        assert_eq!(r.to_ref_string(), "moonshotai/kimi-k2#high");
        assert_eq!(canonical_provider_alias("fireworks"), "fireworks-ai");
        assert_eq!(canonical_provider_alias("vercel-ai-gateway"), "vercel");
    }

    #[test]
    fn resolves_url_templates_and_reports_missing() {
        let mut vars = BTreeMap::new();
        vars.insert("AWS_REGION".into(), "eu-west-2".into());
        let (ok, miss) = resolve_url_templates("https://bedrock-runtime.${AWS_REGION}.amazonaws.com", &vars);
        assert_eq!(ok, "https://bedrock-runtime.eu-west-2.amazonaws.com");
        assert!(miss.is_empty());

        let (bad, miss2) = resolve_url_templates("https://example.com/${SEAVOICE_DEFINITELY_MISSING_VAR}/v1", &vars);
        assert!(bad.contains("${SEAVOICE_DEFINITELY_MISSING_VAR}"));
        assert_eq!(miss2, vec!["SEAVOICE_DEFINITELY_MISSING_VAR"]);
    }
}
