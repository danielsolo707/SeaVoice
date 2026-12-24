//! Provider & API-specific reasoning dialect resolver and live speed policy.
//! Ported from opencode's `packages/core/src/variant.ts`.

use crate::schema::{ReasoningSpec, VariantOption};
use serde_json::{json, Value};

const EFFORTS: &[&str] = &["low", "medium", "high"];
const ANTHROPIC_BUDGET_CEILING: u64 = 32_000;
const ALIBABA_BUDGET_CEILING: u64 = 64_000;

fn mk_variant(id: &str, label: Option<&str>) -> VariantOption {
    VariantOption {
        id: id.to_string(),
        label: label.unwrap_or(id).to_string(),
        ..Default::default()
    }
}

fn push_unique(out: &mut Vec<VariantOption>, v: VariantOption) {
    if !out.iter().any(|x| x.id == v.id) {
        out.push(v);
    }
}

fn claude_info(model_id: &str) -> (Option<&'static str>, u32, u32, bool, bool) {
    let low = model_id.to_ascii_lowercase();
    let family = if low.contains("opus") {
        Some("opus")
    } else if low.contains("sonnet") {
        Some("sonnet")
    } else if low.contains("haiku") {
        Some("haiku")
    } else if low.contains("fable") {
        Some("fable")
    } else if low.contains("mythos") {
        Some("mythos")
    } else {
        None
    };
    let nums: Vec<u32> = low
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty() && s.len() <= 2)
        .filter_map(|s| s.parse::<u32>().ok())
        .collect();
    let major = nums.first().copied().unwrap_or(4);
    let minor = nums.get(1).copied().unwrap_or(0);
    let manual = (major == 3 && minor == 7) || (major == 4 && minor < 6);
    let always = matches!(family, Some("fable" | "mythos")) || low.contains("mythos-preview");
    (family, major, minor, manual, always)
}

fn budget_pair(max_budget: u64, min_budget: u64, out_limit: u64, ceiling: u64) -> (u64, u64) {
    let effective_out = if out_limit > 1 { out_limit - 1 } else { ceiling };
    let cap = max_budget.min(effective_out).min(ceiling.saturating_sub(1));
    if cap == 0 {
        return (0, 0);
    }
    let high = (cap.saturating_add(1) / 2).max(min_budget).min(cap);
    (high, cap)
}

/// Resolve all valid reasoning/thinking variants for a `(provider_id, protocol, model_id)` tuple.
pub fn resolve_variants(
    provider_id: &str,
    protocol: &str,
    model_id: &str,
    reasoning: &ReasoningSpec,
    output_limit: u64,
) -> Vec<VariantOption> {
    if !reasoning.supported {
        return Vec::new();
    }
    let p = provider_id.to_ascii_lowercase();
    let mid = model_id.to_ascii_lowercase();
    let has_toggle = reasoning.toggle == Some(true);
    let efforts: Vec<String> = reasoning
        .effort
        .as_deref()
        .map(|list| {
            list.iter()
                .filter(|v| v.as_str() != "default")
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let has_effort = reasoning.effort.is_some();
    let budget_spec = reasoning.budget.as_ref();

    let mut out = Vec::new();

    // Helper for OpenAI-style `reasoning_effort`.
    let make_effort = |eff: &str| -> VariantOption {
        let mut v = mk_variant(eff, None);
        if protocol == "messages" {
            let (family, major, minor, manual, always) = claude_info(&mid);
            let opus45 = family == Some("opus") && major == 4 && minor == 5;
            if eff == "none" && !always {
                v.thinking_type = Some("disabled".into());
            } else if manual && !opus45 {
                let (high, max_b) = budget_pair(16_000, 1_024, output_limit, ANTHROPIC_BUDGET_CEILING);
                v.thinking_type = Some("enabled".into());
                v.thinking_budget = Some(if eff == "max" || eff == "xhigh" { max_b } else { high });
            } else if p.starts_with("alibaba") {
                v.thinking_type = Some(if eff == "none" { "disabled" } else { "enabled" }.into());
                v.reasoning_effort = Some(eff.into());
            } else if p.starts_with("zai") {
                v.thinking_type = Some(
                    if eff == "none" || eff == "minimal" { "disabled" } else { "enabled" }.into(),
                );
                v.reasoning_effort = Some(eff.into());
            } else if p.starts_with("moonshot") {
                v.reasoning_effort = Some(eff.into());
            } else {
                v.thinking_type = Some(if opus45 { "enabled" } else { "adaptive" }.into());
                v.reasoning_effort = Some(eff.into());
                if opus45 {
                    let t = 16_000u64.min(output_limit.saturating_sub(1));
                    if t >= 1024 {
                        v.thinking_budget = Some(t);
                    }
                }
            }
        } else if protocol == "generate-content" || protocol == "interactions" {
            v.reasoning_effort = Some(eff.into());
        } else if p == "deepseek" {
            if eff == "none" {
                v.thinking_type = Some("disabled".into());
            } else {
                v.thinking_type = Some("enabled".into());
                v.reasoning_effort = Some(eff.into());
            }
        } else if p.starts_with("alibaba") {
            if eff == "none" {
                v.enable_thinking = Some(false);
            } else {
                v.enable_thinking = Some(true);
                v.reasoning_effort = Some(eff.into());
            }
        } else if p == "nvidia" && mid.contains("deepseek-v4") {
            if eff == "none" {
                v.body_overlay.insert("chat_template_kwargs".into(), json!({ "thinking": false }));
            } else {
                v.body_overlay.insert(
                    "chat_template_kwargs".into(),
                    json!({ "thinking": true, "reasoning_effort": eff }),
                );
            }
        } else if p == "cloudflare-workers-ai" && eff == "none" {
            v.body_overlay.insert(
                "chat_template_kwargs".into(),
                json!({ "enable_thinking": false, "thinking": false }),
            );
        } else if p == "baseten" && (mid.contains("glm-5.2") || mid.contains("glm-5-2")) {
            v.reasoning_effort = Some(eff.into());
            v.body_overlay.insert(
                "chat_template_args".into(),
                json!({ "enable_thinking": eff != "none" }),
            );
        } else if p.starts_with("zai") {
            if eff == "none" || eff == "minimal" {
                v.thinking_type = Some("disabled".into());
            } else {
                v.thinking_type = Some("enabled".into());
                v.reasoning_effort = Some(eff.into());
                v.body_overlay.insert(
                    "thinking".into(),
                    json!({ "type": "enabled", "clear_thinking": false }),
                );
            }
        } else if protocol == "converse" {
            v.reasoning_effort = Some(eff.into());
        } else {
            v.reasoning_effort = Some(eff.into());
        }
        v
    };

    // Toggle off variant (`none`) when supported.
    if has_toggle {
        let mut off = mk_variant("none", Some("Off (Fastest)"));
        let mut on = mk_variant("thinking", Some("Thinking"));
        if protocol == "messages" {
            let (_, _, _, _, always) = claude_info(&mid);
            if !always {
                off.thinking_type = Some("disabled".into());
                on.thinking_type = Some("adaptive".into());
                push_unique(&mut out, off);
                if !has_effort && budget_spec.is_none() {
                    push_unique(&mut out, on);
                }
            }
        } else if protocol == "generate-content" || protocol == "interactions" {
            off.thinking_budget = Some(0);
            on.body_overlay.insert("thinking_budget".into(), json!(-1));
            push_unique(&mut out, off);
            if !has_effort && budget_spec.is_none() {
                push_unique(&mut out, on);
            }
        } else if p == "deepseek" || p == "moonshotai" {
            off.thinking_type = Some("disabled".into());
            on.thinking_type = Some("enabled".into());
            push_unique(&mut out, off);
            if !has_effort && budget_spec.is_none() {
                push_unique(&mut out, on);
            }
        } else if p.starts_with("alibaba") || p == "ollama" {
            off.enable_thinking = Some(false);
            on.enable_thinking = Some(true);
            push_unique(&mut out, off);
            if !has_effort && budget_spec.is_none() {
                push_unique(&mut out, on);
            }
        } else if p == "venice" || p == "openrouter" || p == "deepinfra" {
            off.body_overlay.insert("reasoning".into(), json!({ "enabled": false }));
            on.body_overlay.insert("reasoning".into(), json!({ "enabled": true }));
            push_unique(&mut out, off);
            if !has_effort && budget_spec.is_none() {
                push_unique(&mut out, on);
            }
        } else if p == "cloudflare-workers-ai" {
            off.body_overlay.insert("chat_template_kwargs".into(), json!({ "enable_thinking": false, "thinking": false }));
            on.body_overlay.insert("chat_template_kwargs".into(), json!({ "enable_thinking": true, "thinking": true }));
            push_unique(&mut out, off);
            if !has_effort && budget_spec.is_none() {
                push_unique(&mut out, on);
            }
        } else if p == "nvidia" {
            let key = if mid.contains("deepseek") || mid.contains("kimi") { "thinking" } else { "enable_thinking" };
            off.body_overlay.insert("chat_template_kwargs".into(), json!({ key: false }));
            on.body_overlay.insert("chat_template_kwargs".into(), json!({ key: true }));
            push_unique(&mut out, off);
            if !has_effort && budget_spec.is_none() {
                push_unique(&mut out, on);
            }
        } else {
            off.reasoning_effort = Some("none".into());
            push_unique(&mut out, off);
            if !has_effort && budget_spec.is_none() {
                push_unique(&mut out, on);
            }
        }
    }

    if has_effort {
        let list: Vec<String> = if !efforts.is_empty() {
            efforts
        } else if protocol == "responses" {
            vec!["none", "minimal", "low", "medium", "high", "xhigh"]
                .into_iter()
                .map(String::from)
                .collect()
        } else if p == "deepseek" || p == "moonshotai" {
            vec!["low", "high", "max"].into_iter().map(String::from).collect()
        } else {
            EFFORTS.iter().map(|s| (*s).to_string()).collect()
        };
        for eff in list {
            push_unique(&mut out, make_effort(&eff));
        }
    } else if let Some(bs) = budget_spec {
        let ceiling = if p.starts_with("alibaba") {
            ALIBABA_BUDGET_CEILING
        } else if protocol == "messages" {
            ANTHROPIC_BUDGET_CEILING
        } else if output_limit > 0 {
            output_limit
        } else {
            32_000
        };
        let min_b = bs.min.unwrap_or(0.0).max(0.0) as u64;
        let max_b = bs.max.unwrap_or(ceiling as f64).max(0.0) as u64;
        let (high, max_val) = budget_pair(max_b, min_b, output_limit, ceiling);
        if max_val > 0 {
            let mut vh = mk_variant("high", Some("High"));
            let mut vm = mk_variant("max", Some("Max"));
            if protocol == "messages" {
                vh.thinking_type = Some("enabled".into());
                vh.thinking_budget = Some(high);
                vm.thinking_type = Some("enabled".into());
                vm.thinking_budget = Some(max_val);
            } else if protocol == "generate-content" {
                vh.thinking_budget = Some(high);
                vm.thinking_budget = Some(max_val);
            } else if p.starts_with("alibaba") {
                vh.enable_thinking = Some(true);
                vh.thinking_budget = Some(high);
                vm.enable_thinking = Some(true);
                vm.thinking_budget = Some(max_val);
            } else if p == "openrouter" {
                vh.body_overlay.insert("reasoning".into(), json!({ "max_tokens": high }));
                vm.body_overlay.insert("reasoning".into(), json!({ "max_tokens": max_val }));
            }
            push_unique(&mut out, vh);
            push_unique(&mut out, vm);
        }
    }

    out
}

pub fn pick_default_variant(reasoning: &ReasoningSpec, variants: &[VariantOption]) -> Option<String> {
    if !reasoning.supported || variants.is_empty() {
        return None;
    }
    let def = reasoning.default.as_ref()?;
    let ty = def.get("type").and_then(Value::as_str)?;
    let target_id = match ty {
        "effort" => def.get("value").and_then(Value::as_str).map(String::from),
        "toggle" => def
            .get("value")
            .and_then(Value::as_bool)
            .map(|b| if b { "thinking" } else { "none" }.to_string()),
        _ => None,
    }?;
    variants.iter().find(|v| v.id == target_id).map(|v| v.id.clone())
}

/// Choose the optimal variant for SeaVoice's policy:
/// - `"fastest"` (Live subtitles): prefer `none` -> `minimal` -> `low` -> `default`
/// - `"balanced"`: prefer `low` -> `minimal` -> `medium` -> `none`
/// - `"quality"` (Retranslate / Lookup / Dubbing): prefer `high` -> `max` -> `medium` -> `thinking`
pub fn pick_variant_for_policy(
    policy: &str,
    explicit: Option<&str>,
    variants: &[VariantOption],
) -> Option<VariantOption> {
    if variants.is_empty() {
        return None;
    }
    if let Some(ex) = explicit.filter(|s| !s.trim().is_empty() && *s != "default") {
        if let Some(found) = variants.iter().find(|v| v.id.eq_ignore_ascii_case(ex.trim())) {
            return Some(found.clone());
        }
    }
    let order: &[&str] = match policy.trim().to_ascii_lowercase().as_str() {
        "quality" => &["high", "max", "xhigh", "medium", "thinking"],
        "balanced" => &["low", "minimal", "medium", "none"],
        _ => &["none", "minimal", "low", "medium"],
    };
    for want in order {
        if let Some(found) = variants.iter().find(|v| v.id == *want) {
            return Some(found.clone());
        }
    }
    None
}

/// Merge a resolved `VariantOption` onto an OpenAI Chat Completions JSON body.
pub fn apply_variant_openai_chat(body: &mut Value, provider_id: &str, variant: Option<&VariantOption>) {
    let Some(v) = variant else { return };
    let obj = match body.as_object_mut() {
        Some(o) => o,
        None => return,
    };
    if provider_id.eq_ignore_ascii_case("openrouter") {
        if let Some(eff) = &v.reasoning_effort {
            obj.insert("reasoning".into(), json!({ "effort": eff }));
        }
    } else if let Some(eff) = &v.reasoning_effort {
        obj.insert("reasoning_effort".into(), json!(eff));
    }
    if let Some(en) = v.enable_thinking {
        obj.insert("enable_thinking".into(), json!(en));
    }
    if let Some(tt) = &v.thinking_type {
        obj.entry("thinking".to_string())
            .or_insert_with(|| json!({ "type": tt }));
    }
    if let Some(tb) = v.thinking_budget {
        obj.insert("thinking_budget".into(), json!(tb));
    }
    for (k, val) in &v.body_overlay {
        obj.insert(k.clone(), val.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolves_dialects_and_picks_fastest_for_live() {
        let spec = ReasoningSpec {
            supported: true,
            toggle: Some(true),
            effort: Some(vec!["low".into(), "high".into(), "max".into()]),
            ..Default::default()
        };
        let ds = resolve_variants("deepseek", "chat-completions", "deepseek-v4", &spec, 16_384);
        assert!(ds.iter().any(|v| v.id == "none" && v.thinking_type.as_deref() == Some("disabled")));
        let live_pick = pick_variant_for_policy("fastest", None, &ds).unwrap();
        assert_eq!(live_pick.id, "none");
        let qual_pick = pick_variant_for_policy("quality", None, &ds).unwrap();
        assert_eq!(qual_pick.id, "high");

        let mut body = json!({ "model": "deepseek-v4", "messages": [] });
        apply_variant_openai_chat(&mut body, "deepseek", Some(&live_pick));
        assert_eq!(body["thinking"]["type"], "disabled");

        let claude = resolve_variants("anthropic", "messages", "claude-sonnet-4-6", &spec, 64_000);
        assert!(claude.iter().any(|v| v.id == "high" && v.thinking_type.as_deref() == Some("adaptive")));
    }
}
