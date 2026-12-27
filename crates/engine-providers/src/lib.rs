//! `engine-providers`: SeaVoice's single source of truth for external AI providers & models.
//! Combines the full models.dev v2 catalog (341 providers, 11,957 models, voice overlay) with
//! OpenCode-grade reasoning dialects, speed tiers, cost/budget engine, error classifier,
//! smart retry policies, multi-account DPAPI vault, OAuth (PKCE/paste/refresh lock),
//! AWS SigV4 / Google ADC signers, custom OpenAI/Anthropic-compatible CRUD, multi-protocol
//! request/SSE handling, and live verification/model discovery.

pub mod catalog;
pub mod classify;
pub mod cost;
pub mod oauth;
pub mod oauth_presets;
pub mod protocols;
pub mod retry;
pub mod schema;
pub mod secret;
pub mod signers;
pub mod variants;
pub mod vault;
pub mod verify;

pub use catalog::{collapse_aliases, compare_newest_first, default_auth_header_mode, is_local_provider_id, speed_tier_of_id, CatalogMeta, CatalogSnapshot, CatalogStore};
pub use classify::{actionable_fix_hint, classify_http_failure, classify_transport_error, headers_to_btree, ClassifiedError, ErrorKind, RateLimitInfo};
pub use cost::{estimate_cost_usd, estimate_per_1k_lines_usd, evaluate_budget, BudgetAction, BudgetPolicy, BudgetStatus, TokenUsage};
pub use oauth::{
    extract_chatgpt_account_id_from_jwt, is_chatgpt_codex_base_url, is_openai_platform_default,
    is_raw_github_oauth_token, CopilotSessionToken, OAuthAttemptStatus, OAuthManager,
    OAuthStartReq, CHATGPT_CODEX_BASE_URL,
};
pub use oauth_presets::{oauth_presets_for, OAuthPresetInfo};
pub use protocols::{apply_auth_headers, build_text_request, parse_sse_delta, parse_sse_text_response, parse_text_response, BuiltHttpRequest, ChatMessage, TextRequestPayload, TextResponse};
pub use retry::{timeouts_for_model, FamilyTimeouts, RetryPolicy};
pub use schema::{canonical_provider_alias, resolve_url_templates, ApiCompat, ApiEndpoint, CatalogModel, CatalogProvider, ModelCost, ModelLimits, ModelRef, ModelStatus, ModelType, ProviderFormField, ProviderSummary, ReasoningSpec, RouteSpec, SpeedTierInfo, VariantOption};
pub use secret::{is_sensitive_header, key_hint, redact_and_truncate, redact_text, redact_url, Secret};
pub use signers::{attribution_headers, detect_google_adc_path, sign_aws_sigv4, AwsCredentials};
pub use variants::{apply_variant_openai_chat, pick_default_variant, pick_variant_for_policy, resolve_variants};
pub use vault::{detect_env_key, detected_env_names, read_connected_provider_ids_readonly, AccountSummary, AccountUpsertReq, AuthKind, CustomModelDef, CustomProviderDef, DefaultModelsByRole, OAuthTokenData, ResolvedCredential, SanitizedExport, VaultV2};
pub use verify::{discover_remote_models, is_ssrf_blocked_url, verify_provider_connection, VerifyReport};
