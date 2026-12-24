//! Unified multi-protocol inference builders, response parsers, SSE stream decoders,
//! and token-usage extractors covering:
//! - `chat-completions` (OpenAI, DeepSeek, Groq, OpenRouter, Alibaba, Z.AI, Moonshot, Venice, LM Studio, Ollama, Custom)
//! - `responses` / `open-responses` (OpenAI Responses API)
//! - `messages` (Anthropic Messages API — WITH REAL SSE STREAMING!)
//! - `generate-content` (Google Gemini native API)
//! - `cohere-chat` (Cohere v2 native)
//! - `converse` (Amazon Bedrock Runtime with pure-Rust AWS SigV4!)
//! - `transcriptions` (OpenAI/Groq/Fireworks/Mistral/Alibaba/DeepInfra multipart + ElevenLabs/AssemblyAI notes)

use crate::cost::TokenUsage;
use crate::schema::{RouteSpec, VariantOption};
use crate::signers::{attribution_headers, sign_aws_sigv4, AwsCredentials};
use crate::variants::apply_variant_openai_chat;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::time::{SystemTime, UNIX_EPOCH};

pub const USER_AGENT: &str = "SeaVoice/0.2";

#[derive(Debug, Clone)]
pub struct ChatMessage {
    pub role: String, // "user" | "assistant"
    pub content: String,
}

#[derive(Debug, Clone)]
pub struct TextRequestPayload {
    pub system: String,
    pub messages: Vec<ChatMessage>,
    pub max_tokens: u64,
    pub temperature: Option<f64>,
    pub stream: bool,
    pub variant: Option<VariantOption>,
    pub prompt_cache_key: Option<String>,
}

#[derive(Debug, Clone)]
pub struct TextResponse {
    pub text: String,
    pub usage: TokenUsage,
}

#[derive(Debug, Clone)]
pub struct BuiltHttpRequest {
    pub url: String,
    pub headers: BTreeMap<String, String>,
    pub body: Value,
}

fn unix_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// Apply authentication & attribution headers cleanly (never emits X-Stainless-*).
pub fn apply_auth_headers(
    headers: &mut BTreeMap<String, String>,
    route: &RouteSpec,
    api_key: &str,
) {
    headers.insert("User-Agent".into(), USER_AGENT.into());
    headers.insert("Content-Type".into(), "application/json".into());
    for (k, v) in attribution_headers(&route.provider_id) {
        headers.entry(k).or_insert(v);
    }
    for (k, v) in &route.extra_headers {
        if !k.to_ascii_lowercase().starts_with("x-stainless") {
            headers.insert(k.clone(), v.clone());
        }
    }
    if api_key.is_empty() {
        if matches!(route.provider_id.as_str(), "lmstudio" | "ollama" | "local-gguf") {
            headers.insert("Authorization".into(), "Bearer lm-studio".into());
        }
        return;
    }
    match route.auth_header_mode.as_str() {
        "x-api-key" => {
            headers.insert("x-api-key".into(), api_key.to_string());
            if route.protocol == "messages" {
                headers.entry("anthropic-version".into()).or_insert_with(|| "2023-06-01".into());
            }
        }
        "api-key" => {
            headers.insert("api-key".into(), api_key.to_string());
        }
        "x-goog-api-key" => {
            headers.insert("x-goog-api-key".into(), api_key.to_string());
        }
        "xi-api-key" => {
            headers.insert("xi-api-key".into(), api_key.to_string());
        }
        "token" => {
            headers.insert("Authorization".into(), format!("Token {api_key}"));
        }
        "raw" => {
            headers.insert("Authorization".into(), api_key.to_string());
        }
        "none" | "aws-sigv4" => {}
        _ => {
            headers.insert("Authorization".into(), format!("Bearer {api_key}"));
        }
    }
}

/// Build the exact URL, headers, and JSON body for any supported text/translation protocol.
pub fn build_text_request(
    route: &RouteSpec,
    api_key: &str,
    setup_vars: &BTreeMap<String, String>,
    payload: &TextRequestPayload,
) -> Result<BuiltHttpRequest, String> {
    if !route.unresolved_vars.is_empty() {
        return Err(format!(
            "Unresolved provider variables: {}",
            route.unresolved_vars.join(", ")
        ));
    }
    let base = route.base_url.trim_end_matches('/');
    let mut headers = BTreeMap::new();
    apply_auth_headers(&mut headers, route, api_key);

    match route.protocol.as_str() {
        "messages" => {
            headers.entry("anthropic-version".into()).or_insert_with(|| "2023-06-01".into());
            let mut body = json!({
                "model": route.model_id,
                "max_tokens": payload.max_tokens.max(128),
                "system": [{
                    "type": "text",
                    "text": payload.system,
                    "cache_control": { "type": "ephemeral" }
                }],
                "messages": payload.messages.iter().map(|m| json!({
                    "role": m.role,
                    "content": m.content,
                })).collect::<Vec<_>>(),
            });
            if payload.stream {
                body["stream"] = json!(true);
            }
            if route.temperature_allowed {
                if let Some(t) = payload.temperature {
                    body["temperature"] = json!(t.clamp(0.0, 1.0));
                }
            }
            if let Some(v) = &payload.variant {
                if let Some(tt) = &v.thinking_type {
                    let mut th = json!({ "type": tt });
                    if tt == "enabled" {
                        if let Some(b) = v.thinking_budget {
                            th["budget_tokens"] = json!(b);
                        }
                    }
                    body["thinking"] = th;
                    // Anthropic rejects temperature when thinking is enabled.
                    if tt != "disabled" {
                        if let Some(o) = body.as_object_mut() {
                            o.remove("temperature");
                        }
                    }
                }
                if let Some(eff) = &v.reasoning_effort {
                    if eff != "none" {
                        body["output_config"] = json!({ "effort": eff });
                    }
                }
            }
            let url = format!("{base}/messages");
            Ok(BuiltHttpRequest { url, headers, body })
        }
        "responses" => {
            let input: Vec<Value> = payload
                .messages
                .iter()
                .map(|m| json!({ "role": m.role, "content": m.content }))
                .collect();
            let mut body = json!({
                "model": route.model_id,
                "instructions": payload.system,
                "input": input,
                "max_output_tokens": payload.max_tokens.max(128),
            });
            if payload.stream {
                body["stream"] = json!(true);
            }
            if let Some(tier) = &route.service_tier {
                body["service_tier"] = json!(tier);
            }
            if let Some(v) = &payload.variant {
                if let Some(eff) = &v.reasoning_effort {
                    body["reasoning"] = json!({ "effort": eff });
                }
            }
            if let Some(pck) = &payload.prompt_cache_key {
                body["prompt_cache_key"] = json!(pck);
            }
            let url = format!("{base}/responses");
            Ok(BuiltHttpRequest { url, headers, body })
        }
        "generate-content" => {
            let contents: Vec<Value> = payload
                .messages
                .iter()
                .map(|m| {
                    let role = if m.role == "assistant" { "model" } else { "user" };
                    json!({ "role": role, "parts": [{ "text": m.content }] })
                })
                .collect();
            let mut gen_cfg = json!({ "maxOutputTokens": payload.max_tokens.max(128) });
            if route.temperature_allowed {
                if let Some(t) = payload.temperature {
                    gen_cfg["temperature"] = json!(t.clamp(0.0, 2.0));
                }
            }
            if let Some(v) = &payload.variant {
                if let Some(tb) = v.thinking_budget {
                    gen_cfg["thinkingConfig"] = json!({ "thinkingBudget": tb });
                } else if let Some(eff) = &v.reasoning_effort {
                    gen_cfg["thinkingConfig"] = json!({ "thinkingLevel": eff });
                }
            }
            let body = json!({
                "systemInstruction": { "parts": [{ "text": payload.system }] },
                "contents": contents,
                "generationConfig": gen_cfg,
            });
            let action = if payload.stream {
                "streamGenerateContent?alt=sse"
            } else {
                "generateContent"
            };
            let url = format!("{base}/models/{}:{action}", route.model_id);
            Ok(BuiltHttpRequest { url, headers, body })
        }
        "cohere-chat" => {
            let mut msgs = vec![json!({ "role": "system", "content": payload.system })];
            for m in &payload.messages {
                msgs.push(json!({ "role": m.role, "content": m.content }));
            }
            let mut body = json!({
                "model": route.model_id,
                "messages": msgs,
                "max_tokens": payload.max_tokens.max(128),
            });
            if route.temperature_allowed {
                if let Some(t) = payload.temperature {
                    body["temperature"] = json!(t);
                }
            }
            if payload.stream {
                body["stream"] = json!(true);
            }
            let url = format!("{base}/chat");
            Ok(BuiltHttpRequest { url, headers, body })
        }
        "converse" => {
            let creds = AwsCredentials::from_setup_or_env(setup_vars)
                .ok_or_else(|| "AWS credentials (AWS_ACCESS_KEY_ID, AWS_SECRET_ACCESS_KEY) required for Bedrock".to_string())?;
            let msgs: Vec<Value> = payload
                .messages
                .iter()
                .map(|m| json!({ "role": m.role, "content": [{ "text": m.content }] }))
                .collect();
            let mut inf_cfg = json!({ "maxTokens": payload.max_tokens.max(128) });
            if route.temperature_allowed {
                if let Some(t) = payload.temperature {
                    inf_cfg["temperature"] = json!(t.clamp(0.0, 1.0));
                }
            }
            let body = json!({
                "system": [{ "text": payload.system }],
                "messages": msgs,
                "inferenceConfig": inf_cfg,
            });
            let url = format!("{base}/model/{}/converse", route.model_id);
            let raw_bytes = serde_json::to_vec(&body).map_err(|e| e.to_string())?;
            let signed = sign_aws_sigv4("POST", &url, &raw_bytes, "bedrock", &creds, unix_secs())?;
            headers.extend(signed);
            Ok(BuiltHttpRequest { url, headers, body })
        }
        _ => {
            // Default: OpenAI `chat-completions` (covers 9,600+ models + local LM Studio / Ollama / Custom!)
            let mut msgs = vec![json!({ "role": "system", "content": payload.system })];
            for m in &payload.messages {
                msgs.push(json!({ "role": m.role, "content": m.content }));
            }
            let mut body = json!({
                "model": route.model_id,
                "messages": msgs,
            });
            let max_tok_field = route
                .compat
                .max_tokens_field
                .as_deref()
                .unwrap_or_else(|| {
                    let ml = route.model_id.to_ascii_lowercase();
                    if ml.starts_with("gpt-5") || ml.starts_with("o1") || ml.starts_with("o3") || ml.starts_with("o4") {
                        "max_completion_tokens"
                    } else {
                        "max_tokens"
                    }
                });
            body[max_tok_field] = json!(payload.max_tokens.max(128));
            if route.temperature_allowed {
                if let Some(t) = payload.temperature {
                    body["temperature"] = json!(t.clamp(0.0, 2.0));
                }
            }
            if let Some(tier) = &route.service_tier {
                body["service_tier"] = json!(tier);
            }
            if payload.stream {
                body["stream"] = json!(true);
                body["stream_options"] = json!({ "include_usage": true });
            }
            apply_variant_openai_chat(&mut body, &route.provider_id, payload.variant.as_ref());
            let path = route.path.as_deref().unwrap_or("/chat/completions");
            let url = format!("{base}{path}");
            Ok(BuiltHttpRequest { url, headers, body })
        }
    }
}

/// Extract text and token usage from a non-streaming JSON response.
pub fn parse_text_response(protocol: &str, v: &Value) -> TextResponse {
    match protocol {
        "messages" => {
            let text = v["content"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter(|b| b["type"].as_str() == Some("text"))
                        .filter_map(|b| b["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("")
                })
                .unwrap_or_default();
            let usage = TokenUsage {
                input_tokens: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
                cache_read_tokens: v["usage"]["cache_read_input_tokens"].as_u64().unwrap_or(0),
                cache_write_tokens: v["usage"]["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                ..Default::default()
            };
            TextResponse { text, usage }
        }
        "responses" => {
            let text = v["output_text"]
                .as_str()
                .map(String::from)
                .unwrap_or_else(|| {
                    v["output"]
                        .as_array()
                        .map(|items| {
                            items
                                .iter()
                                .flat_map(|it| it["content"].as_array().into_iter().flatten())
                                .filter_map(|c| c["text"].as_str())
                                .collect::<Vec<_>>()
                                .join("")
                        })
                        .unwrap_or_default()
                });
            let usage = TokenUsage {
                input_tokens: v["usage"]["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: v["usage"]["output_tokens"].as_u64().unwrap_or(0),
                reasoning_tokens: v["usage"]["output_tokens_details"]["reasoning_tokens"].as_u64().unwrap_or(0),
                cache_read_tokens: v["usage"]["input_tokens_details"]["cached_tokens"].as_u64().unwrap_or(0),
                ..Default::default()
            };
            TextResponse { text, usage }
        }
        "generate-content" => {
            let text = v["candidates"][0]["content"]["parts"]
                .as_array()
                .map(|parts| {
                    parts
                        .iter()
                        .filter(|p| !p["thought"].as_bool().unwrap_or(false))
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("")
                })
                .unwrap_or_default();
            let usage = TokenUsage {
                input_tokens: v["usageMetadata"]["promptTokenCount"].as_u64().unwrap_or(0),
                output_tokens: v["usageMetadata"]["candidatesTokenCount"].as_u64().unwrap_or(0),
                reasoning_tokens: v["usageMetadata"]["thoughtsTokenCount"].as_u64().unwrap_or(0),
                cache_read_tokens: v["usageMetadata"]["cachedContentTokenCount"].as_u64().unwrap_or(0),
                ..Default::default()
            };
            TextResponse { text, usage }
        }
        "cohere-chat" => {
            let text = v["message"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let usage = TokenUsage {
                input_tokens: v["usage"]["tokens"]["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: v["usage"]["tokens"]["output_tokens"].as_u64().unwrap_or(0),
                ..Default::default()
            };
            TextResponse { text, usage }
        }
        "converse" => {
            let text = v["output"]["message"]["content"][0]["text"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let usage = TokenUsage {
                input_tokens: v["usage"]["inputTokens"].as_u64().unwrap_or(0),
                output_tokens: v["usage"]["outputTokens"].as_u64().unwrap_or(0),
                ..Default::default()
            };
            TextResponse { text, usage }
        }
        _ => {
            let text = v["choices"][0]["message"]["content"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let usage = TokenUsage {
                input_tokens: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
                output_tokens: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
                reasoning_tokens: v["usage"]["completion_tokens_details"]["reasoning_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                cache_read_tokens: v["usage"]["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                ..Default::default()
            };
            TextResponse { text, usage }
        }
    }
}

/// Parse one SSE `data:` JSON line across all streaming protocols into `(delta_text, optional_usage)`.
pub fn parse_sse_delta(protocol: &str, data: &str) -> (Option<String>, Option<TokenUsage>) {
    if data.is_empty() || data == "[DONE]" {
        return (None, None);
    }
    let Ok(v) = serde_json::from_str::<Value>(data) else {
        return (None, None);
    };
    match protocol {
        "messages" => {
            let delta = (v["type"].as_str() == Some("content_block_delta")
                && v["delta"]["type"].as_str() == Some("text_delta"))
            .then(|| v["delta"]["text"].as_str().map(String::from))
            .flatten();
            let usage = (v["type"].as_str() == Some("message_delta")
                || v["type"].as_str() == Some("message_start"))
            .then(|| {
                let u = if v["usage"].is_object() { &v["usage"] } else { &v["message"]["usage"] };
                u.is_object().then(|| TokenUsage {
                    input_tokens: u["input_tokens"].as_u64().unwrap_or(0),
                    output_tokens: u["output_tokens"].as_u64().unwrap_or(0),
                    cache_read_tokens: u["cache_read_input_tokens"].as_u64().unwrap_or(0),
                    cache_write_tokens: u["cache_creation_input_tokens"].as_u64().unwrap_or(0),
                    ..Default::default()
                })
            })
            .flatten();
            (delta, usage)
        }
        "responses" => {
            let delta = (v["type"].as_str() == Some("response.output_text.delta"))
                .then(|| v["delta"].as_str().map(String::from))
                .flatten();
            let usage = (v["type"].as_str() == Some("response.completed")).then(|| TokenUsage {
                input_tokens: v["response"]["usage"]["input_tokens"].as_u64().unwrap_or(0),
                output_tokens: v["response"]["usage"]["output_tokens"].as_u64().unwrap_or(0),
                cache_read_tokens: v["response"]["usage"]["input_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                ..Default::default()
            });
            (delta, usage)
        }
        "generate-content" => {
            let delta = v["candidates"][0]["content"]["parts"]
                .as_array()
                .map(|parts| {
                    parts
                        .iter()
                        .filter(|p| !p["thought"].as_bool().unwrap_or(false))
                        .filter_map(|p| p["text"].as_str())
                        .collect::<Vec<_>>()
                        .join("")
                })
                .filter(|s| !s.is_empty());
            let usage = v["usageMetadata"].is_object().then(|| TokenUsage {
                input_tokens: v["usageMetadata"]["promptTokenCount"].as_u64().unwrap_or(0),
                output_tokens: v["usageMetadata"]["candidatesTokenCount"].as_u64().unwrap_or(0),
                reasoning_tokens: v["usageMetadata"]["thoughtsTokenCount"].as_u64().unwrap_or(0),
                ..Default::default()
            });
            (delta, usage)
        }
        "cohere-chat" => {
            let delta = (v["type"].as_str() == Some("content-delta"))
                .then(|| v["delta"]["message"]["content"]["text"].as_str().map(String::from))
                .flatten();
            (delta, None)
        }
        _ => {
            let delta = v["choices"][0]["delta"]["content"]
                .as_str()
                .map(String::from);
            let usage = v["usage"].is_object().then(|| TokenUsage {
                input_tokens: v["usage"]["prompt_tokens"].as_u64().unwrap_or(0),
                output_tokens: v["usage"]["completion_tokens"].as_u64().unwrap_or(0),
                reasoning_tokens: v["usage"]["completion_tokens_details"]["reasoning_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                cache_read_tokens: v["usage"]["prompt_tokens_details"]["cached_tokens"]
                    .as_u64()
                    .unwrap_or(0),
                ..Default::default()
            });
            (delta, usage)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{ApiCompat, ReasoningSpec};

    #[test]
    fn honors_temperature_false_and_builds_anthropic_and_responses_streams() {
        let route_no_temp = RouteSpec {
            provider_id: "openai".into(),
            model_id: "gpt-5-mini".into(),
            protocol: "chat-completions".into(),
            base_url: "https://api.openai.com/v1".into(),
            path: None,
            compat: ApiCompat { max_tokens_field: Some("max_completion_tokens".into()), ..Default::default() },
            temperature_allowed: false,
            reasoning: ReasoningSpec::default(),
            variant: None,
            service_tier: Some("fast".into()),
            auth_header_mode: "bearer".into(),
            extra_headers: BTreeMap::new(),
            unresolved_vars: vec![],
        };
        let req = build_text_request(
            &route_no_temp,
            "sk-test",
            &BTreeMap::new(),
            &TextRequestPayload {
                system: "Translate".into(),
                messages: vec![ChatMessage { role: "user".into(), content: "Hi".into() }],
                max_tokens: 256,
                temperature: Some(0.22),
                stream: true,
                variant: None,
                prompt_cache_key: None,
            },
        )
        .unwrap();
        assert!(req.body.get("temperature").is_none());
        assert_eq!(req.body["max_completion_tokens"], 256);
        assert_eq!(req.body["service_tier"], "fast");

        let (d, u) = parse_sse_delta("messages", r#"{"type":"content_block_delta","delta":{"type":"text_delta","text":"سلام"}}"#);
        assert_eq!(d.as_deref(), Some("سلام"));
        assert!(u.is_none());

        let (rd, _) = parse_sse_delta("responses", r#"{"type":"response.output_text.delta","delta":"hello"}"#);
        assert_eq!(rd.as_deref(), Some("hello"));
    }
}
