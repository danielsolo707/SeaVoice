//! Cost calculation (text, audio, cache, context tiers, service-tier multipliers,
//! date-scoped promotions) and session/daily budget enforcement.

use crate::schema::ModelCost;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct TokenUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    #[serde(default)]
    pub reasoning_tokens: u64,
    #[serde(default)]
    pub cache_read_tokens: u64,
    #[serde(default)]
    pub cache_write_tokens: u64,
    #[serde(default)]
    pub audio_seconds: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum BudgetAction {
    Warn,
    FallbackLocal,
    PauseCloud,
}

impl Default for BudgetAction {
    fn default() -> Self {
        Self::Warn
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct BudgetPolicy {
    /// Max estimated USD per live session (`None` or `<=0` disables cap).
    #[serde(default)]
    pub session_usd_cap: Option<f64>,
    /// Max estimated USD per UTC day (`None` or `<=0` disables cap).
    #[serde(default)]
    pub daily_usd_cap: Option<f64>,
    #[serde(default)]
    pub action: BudgetAction,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BudgetStatus {
    pub session_usd: f64,
    pub daily_usd: f64,
    pub session_cap: Option<f64>,
    pub daily_cap: Option<f64>,
    pub warning: bool,
    pub exceeded: bool,
    pub action: BudgetAction,
}

/// Resolve the effective base price tier given prompt context size and optional service tier.
fn effective_prices(cost: &ModelCost, context_tokens: u64, service_tier: Option<&str>) -> (f64, f64, f64, f64, f64) {
    let mut input = cost.input;
    let mut output = cost.output;
    let mut cache_read = cost.cache.read.unwrap_or(0.0);
    let mut cache_write = cost.cache.write.unwrap_or(0.0);
    let reasoning = cost.reasoning.unwrap_or(output);

    for tier in &cost.tiers {
        if context_tokens >= tier.min_context {
            if let Some(p) = tier.input {
                input = p;
            }
            if let Some(p) = tier.output {
                output = p;
            }
            if let Some(p) = tier.cache_read {
                cache_read = p;
            }
            if let Some(p) = tier.cache_write {
                cache_write = p;
            }
        }
    }

    let factor = service_tier
        .and_then(|t| cost.service_tier_multipliers.get(t).copied())
        .or_else(|| cost.promotion.as_ref().map(|p| p.factor))
        .unwrap_or(1.0);
    let f = if factor.is_finite() && factor >= 0.0 { factor } else { 1.0 };

    (input * f, output * f, reasoning * f, cache_read * f, cache_write * f)
}

/// Calculate estimated USD cost for one inference call.
pub fn estimate_cost_usd(
    cost: &ModelCost,
    usage: &TokenUsage,
    service_tier: Option<&str>,
) -> f64 {
    let context_tokens = usage
        .input_tokens
        .saturating_add(usage.cache_read_tokens)
        .saturating_add(usage.cache_write_tokens);
    let (in_p, out_p, r_p, cr_p, cw_p) = effective_prices(cost, context_tokens, service_tier);

    let per_in = if cost.input_unit.as_deref() == Some("character") {
        1_000_000.0
    } else {
        1_000_000.0
    };
    let mut total = (usage.input_tokens as f64 / per_in) * in_p
        + (usage.output_tokens as f64 / 1_000_000.0) * out_p
        + (usage.reasoning_tokens as f64 / 1_000_000.0) * r_p
        + (usage.cache_read_tokens as f64 / 1_000_000.0) * cr_p
        + (usage.cache_write_tokens as f64 / 1_000_000.0) * cw_p;

    if usage.audio_seconds > 0.0 {
        if let Some(ap) = cost.audio_input {
            let audio_usd = match cost.audio_input_unit.as_deref() {
                Some("minute") => (usage.audio_seconds / 60.0) * ap,
                Some("second") => usage.audio_seconds * ap,
                // Token-billed audio (e.g. OpenAI Realtime/Transcribe ~25 tokens/sec rough floor when token count missing).
                _ => ((usage.audio_seconds * 25.0) / 1_000_000.0) * ap,
            };
            total += audio_usd;
        }
    }

    if total.is_finite() && total > 0.0 {
        total
    } else {
        0.0
    }
}

/// Rough USD cost for translating 1,000 subtitle lines (~450 input tokens incl. prompt/ctx, ~35 output tokens each).
pub fn estimate_per_1k_lines_usd(cost: &ModelCost, service_tier: Option<&str>) -> f64 {
    let usage = TokenUsage {
        input_tokens: 450_000,
        output_tokens: 35_000,
        ..Default::default()
    };
    (estimate_cost_usd(cost, &usage, service_tier) * 10_000.0).round() / 10_000.0
}

pub fn evaluate_budget(policy: &BudgetPolicy, session_usd: f64, daily_usd: f64) -> BudgetStatus {
    let s_cap = policy.session_usd_cap.filter(|&v| v.is_finite() && v > 0.0);
    let d_cap = policy.daily_usd_cap.filter(|&v| v.is_finite() && v > 0.0);
    let s_warn = s_cap.is_some_and(|c| session_usd >= c * 0.8);
    let d_warn = d_cap.is_some_and(|c| daily_usd >= c * 0.8);
    let s_over = s_cap.is_some_and(|c| session_usd >= c);
    let d_over = d_cap.is_some_and(|c| daily_usd >= c);
    BudgetStatus {
        session_usd,
        daily_usd,
        session_cap: s_cap,
        daily_cap: d_cap,
        warning: s_warn || d_warn,
        exceeded: s_over || d_over,
        action: policy.action.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{CachePrices, CostTierOverride};

    #[test]
    fn calculates_tiered_and_audio_costs_and_budget() {
        let mut cost = ModelCost {
            input: 2.0,
            output: 10.0,
            cache: CachePrices { read: Some(0.2), write: Some(2.5), storage: None },
            audio_input: Some(0.0043),
            audio_input_unit: Some("minute".into()),
            tiers: vec![CostTierOverride {
                min_context: 200_000,
                input: Some(4.0),
                output: Some(15.0),
                cache_read: Some(0.4),
                cache_write: None,
            }],
            ..Default::default()
        };
        cost.service_tier_multipliers.insert("fast".into(), 2.0);

        let u = TokenUsage {
            input_tokens: 100_000,
            output_tokens: 10_000,
            cache_read_tokens: 120_000,
            audio_seconds: 60.0,
            ..Default::default()
        };
        // Context=220k -> tier >=200k => in=4, out=15, cr=0.4
        let usd = estimate_cost_usd(&cost, &u, None);
        let expected = 0.4 + 0.15 + 0.048 + 0.0043;
        assert!((usd - expected).abs() < 1e-6, "got {usd}, expected {expected}");

        let b = evaluate_budget(
            &BudgetPolicy {
                session_usd_cap: Some(0.5),
                daily_usd_cap: None,
                action: BudgetAction::FallbackLocal,
            },
            0.6,
            0.6,
        );
        assert!(b.exceeded && b.warning);
        assert_eq!(b.action, BudgetAction::FallbackLocal);
    }
}
