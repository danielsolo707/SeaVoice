//! Verified preset-driven OAuth configurations (ported from opencode / models.dev).
//!
//! All client IDs, endpoints and scopes here are taken from the checked opencode
//! reference checkout; never invent client IDs. The public `OAuthPresetInfo` is the
//! exact JSON shape served by `GET /api/oauth/presets`, while `OAuthPreset` carries
//! the internal execution details needed by `OAuthManager::start`.

use crate::schema::canonical_provider_alias;
use serde::{Deserialize, Serialize};

/// Public preset description returned by `GET /api/oauth/presets`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthPresetInfo {
    pub method_id: String,
    pub label: String,
    pub description: String,
    /// `"pkce"` | `"device"` | `"pkce-key-exchange"`
    pub flow: String,
    pub authorize_url: Option<String>,
    pub token_url: Option<String>,
    pub device_url: Option<String>,
}

/// Preferred loopback redirect URI shape for providers whose OAuth app only allows
/// fixed redirect URIs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedirectPreference {
    Ephemeral,
    /// Try each port in order (with 10×200ms bind retries), then fall back to ephemeral.
    Fixed {
        host: &'static str,
        ports: Vec<u16>,
        path: &'static str,
    },
}

/// How the token endpoint expects the exchange body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenEncoding {
    Form,
    Json,
}

/// Which field of the token response holds the usable credential.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TokenResponseField {
    AccessToken,
    Key,
    ApiKey,
}

/// Full internal preset (public info + execution parameters).
#[derive(Debug, Clone)]
pub struct OAuthPreset {
    pub info: OAuthPresetInfo,
    pub client_id: Option<String>,
    pub scopes: Vec<String>,
    pub redirect: RedirectPreference,
    /// Extra query parameters appended to the authorize URL.
    pub extra_authorize_params: Vec<(String, String)>,
    /// When true the authorize URL uses `callback_url` instead of `redirect_uri`.
    pub authorize_callback_param: bool,
    /// When true the authorize URL omits `response_type` / `client_id` (OpenRouter PKCE).
    pub authorize_minimal: bool,
    pub token_encoding: TokenEncoding,
    /// Extra fields merged into the token exchange body.
    pub token_extra_fields: Vec<(String, String)>,
    /// HTTP headers sent with the token exchange request.
    pub token_headers: Vec<(String, String)>,
    pub response_field: TokenResponseField,
    /// Extra fields merged into the device authorization request body.
    pub device_extra_fields: Vec<(String, String)>,
    /// HTTP headers sent with the device authorization + polling requests.
    pub device_headers: Vec<(String, String)>,
    /// Extra padding (ms) added to the device polling interval.
    pub device_poll_padding_ms: u64,
    /// Fallback polling interval (seconds) when the device response omits `interval`.
    pub device_default_interval_secs: u64,
    /// Account `base_url` stored on successful sign-in.
    pub account_base_url: Option<String>,
    /// Account `extra_headers` stored on successful sign-in.
    pub account_extra_headers: Vec<(String, String)>,
}

fn info(
    method_id: &str,
    label: &str,
    description: &str,
    flow: &str,
    authorize_url: Option<&str>,
    token_url: Option<&str>,
    device_url: Option<&str>,
) -> OAuthPresetInfo {
    OAuthPresetInfo {
        method_id: method_id.into(),
        label: label.into(),
        description: description.into(),
        flow: flow.into(),
        authorize_url: authorize_url.map(String::from),
        token_url: token_url.map(String::from),
        device_url: device_url.map(String::from),
    }
}

fn canon(provider_id: &str) -> String {
    let c = canonical_provider_alias(provider_id);
    c.trim().to_ascii_lowercase()
}

/// Canonicalize provider aliases that share OAuth presets (e.g. `openai-codex` -> `openai`).
pub fn oauth_preset_provider_key(provider_id: &str) -> String {
    let c = canon(provider_id);
    match c.as_str() {
        "openai-codex" | "openai-chatgpt" => "openai".into(),
        _ => c,
    }
}

/// Build all verified presets for a provider, keeping provider-specific overrides
/// (such as the Codex base URL) for aliased IDs.
pub fn oauth_presets_full_for(provider_id: &str) -> Vec<OAuthPreset> {
    let key = oauth_preset_provider_key(provider_id);
    let is_codex_alias = matches!(canon(provider_id).as_str(), "openai-codex" | "openai-chatgpt");
    let presets = match key.as_str() {
        "openrouter" => vec![OAuthPreset {
            info: info(
                "openrouter-pkce",
                "Sign in with OpenRouter",
                "Authorizes SeaVoice to create a dedicated OpenRouter API key automatically — no key copy-paste.",
                "pkce-key-exchange",
                Some("https://openrouter.ai/auth"),
                Some("https://openrouter.ai/api/v1/auth/keys"),
                None,
            ),
            client_id: None,
            scopes: vec![],
            redirect: RedirectPreference::Ephemeral,
            extra_authorize_params: vec![
                ("key_label".into(), "SeaVoice".into()),
                ("code_challenge_method".into(), "S256".into()),
            ],
            authorize_callback_param: true,
            authorize_minimal: true,
            token_encoding: TokenEncoding::Json,
            token_extra_fields: vec![("code_challenge_method".into(), "S256".into())],
            token_headers: vec![],
            response_field: TokenResponseField::Key,
            device_extra_fields: vec![],
            device_headers: vec![],
            device_poll_padding_ms: 0,
            device_default_interval_secs: 5,
            account_base_url: None,
            account_extra_headers: vec![
                ("HTTP-Referer".into(), "https://seavoice.app".into()),
                ("X-Title".into(), "SeaVoice".into()),
            ],
        }],
        "openai" => {
            let presets = vec![
                OAuthPreset {
                    info: info(
                        "chatgpt-browser",
                        "Sign in with ChatGPT (Codex browser)",
                        "Sign in with your ChatGPT account to use Codex models via browser OAuth (PKCE).",
                        "pkce",
                        Some("https://auth.openai.com/oauth/authorize"),
                        Some("https://auth.openai.com/oauth/token"),
                        None,
                    ),
                    client_id: Some("app_EMoamEEZ73f0CkXaXp7hrann".into()),
                    scopes: vec![
                        "openid".into(),
                        "profile".into(),
                        "email".into(),
                        "offline_access".into(),
                    ],
                    redirect: RedirectPreference::Fixed {
                        host: "localhost",
                        ports: vec![1455, 1457],
                        path: "/auth/callback",
                    },
                    extra_authorize_params: vec![
                        ("id_token_add_organizations".into(), "true".into()),
                        ("codex_cli_simplified_flow".into(), "true".into()),
                        ("originator".into(), "opencode".into()),
                    ],
                    authorize_callback_param: false,
                    authorize_minimal: false,
                    token_encoding: TokenEncoding::Form,
                    token_extra_fields: vec![],
                    token_headers: vec![],
                    response_field: TokenResponseField::AccessToken,
                    device_extra_fields: vec![],
                    device_headers: vec![],
                    device_poll_padding_ms: 0,
                    device_default_interval_secs: 5,
                    account_base_url: Some("https://chatgpt.com/backend-api/codex".into()),
                    account_extra_headers: vec![("originator".into(), "opencode".into())],
                },
                OAuthPreset {
                    info: info(
                        "chatgpt-device",
                        "Sign in with ChatGPT (device code)",
                        "Sign in with a device code using your ChatGPT account (RFC 8628).",
                        "device",
                        None,
                        Some("https://auth.openai.com/oauth/token"),
                        Some("https://auth.openai.com/api/accounts/deviceauth/usercode"),
                    ),
                    client_id: Some("app_EMoamEEZ73f0CkXaXp7hrann".into()),
                    scopes: vec![
                        "openid".into(),
                        "profile".into(),
                        "email".into(),
                        "offline_access".into(),
                    ],
                    redirect: RedirectPreference::Ephemeral,
                    extra_authorize_params: vec![],
                    authorize_callback_param: false,
                    authorize_minimal: false,
                    token_encoding: TokenEncoding::Form,
                    token_extra_fields: vec![],
                    token_headers: vec![],
                    response_field: TokenResponseField::AccessToken,
                    device_extra_fields: vec![],
                    device_headers: vec![],
                    device_poll_padding_ms: 3000,
                    device_default_interval_secs: 5,
                    account_base_url: Some("https://chatgpt.com/backend-api/codex".into()),
                    account_extra_headers: vec![("originator".into(), "opencode".into())],
                },
            ];
            presets
        }
        "github-copilot" => vec![OAuthPreset {
            info: info(
                "device",
                "Login with GitHub Copilot",
                "Sign in with your GitHub account using a device code to enable Copilot models.",
                "device",
                None,
                Some("https://github.com/login/oauth/access_token"),
                Some("https://github.com/login/device/code"),
            ),
            client_id: Some("Ov23li8tweQw6odWQebz".into()),
            scopes: vec!["read:user".into()],
            redirect: RedirectPreference::Ephemeral,
            extra_authorize_params: vec![],
            authorize_callback_param: false,
            authorize_minimal: false,
            token_encoding: TokenEncoding::Form,
            token_extra_fields: vec![(
                "grant_type".into(),
                "urn:ietf:params:oauth:grant-type:device_code".into(),
            )],
            token_headers: vec![("Accept".into(), "application/json".into())],
            response_field: TokenResponseField::AccessToken,
            device_extra_fields: vec![],
            device_headers: vec![("Accept".into(), "application/json".into())],
            device_poll_padding_ms: 3000,
            device_default_interval_secs: 5,
            account_base_url: Some("https://api.githubcopilot.com".into()),
            account_extra_headers: vec![
                ("Editor-Version".into(), "opencode/1.0".into()),
                ("X-GitHub-Api-Version".into(), "2026-08-01".into()),
                ("Openai-Intent".into(), "conversation-edits".into()),
            ],
        }],
        "gitlab" => vec![OAuthPreset {
            info: info(
                "pkce",
                "Login with GitLab (OAuth)",
                "Sign in with GitLab using OAuth 2.0 PKCE.",
                "pkce",
                Some("https://gitlab.com/oauth/authorize"),
                Some("https://gitlab.com/oauth/token"),
                None,
            ),
            client_id: Some(
                "fd180700a8f9c5d5557aca231632dd0611a1135a3bb510a741d5a988a3394fa7".into(),
            ),
            scopes: vec!["api".into()],
            redirect: RedirectPreference::Fixed {
                host: "127.0.0.1",
                ports: vec![8080],
                path: "/callback",
            },
            extra_authorize_params: vec![],
            authorize_callback_param: false,
            authorize_minimal: false,
            token_encoding: TokenEncoding::Form,
            token_extra_fields: vec![],
            token_headers: vec![],
            response_field: TokenResponseField::AccessToken,
            device_extra_fields: vec![],
            device_headers: vec![],
            device_poll_padding_ms: 0,
            device_default_interval_secs: 5,
            account_base_url: None,
            account_extra_headers: vec![],
        }],
        "xai" => vec![OAuthPreset {
            info: info(
                "device",
                "SuperGrok Subscription",
                "Sign in with your xAI / SuperGrok account using a device code.",
                "device",
                None,
                Some("https://auth.x.ai/oauth2/token"),
                Some("https://auth.x.ai/oauth2/device/code"),
            ),
            client_id: Some("b1a00492-073a-47ea-816f-4c329264a828".into()),
            scopes: vec![
                "openid".into(),
                "profile".into(),
                "email".into(),
                "offline_access".into(),
                "grok-cli:access".into(),
                "api:access".into(),
            ],
            redirect: RedirectPreference::Ephemeral,
            extra_authorize_params: vec![],
            authorize_callback_param: false,
            authorize_minimal: false,
            token_encoding: TokenEncoding::Form,
            token_extra_fields: vec![],
            token_headers: vec![],
            response_field: TokenResponseField::AccessToken,
            device_extra_fields: vec![("referrer".into(), "opencode".into())],
            device_headers: vec![],
            device_poll_padding_ms: 3000,
            device_default_interval_secs: 5,
            account_base_url: None,
            account_extra_headers: vec![],
        }],
        "poe" => vec![OAuthPreset {
            info: info(
                "browser",
                "Login with Poe (browser)",
                "Authorize SeaVoice to create a Poe API key via browser sign-in.",
                "pkce",
                Some("https://poe.com/oauth/authorize"),
                Some("https://api.poe.com/token"),
                None,
            ),
            client_id: Some("client_728290227fc048cc9262091a1ea197ea".into()),
            scopes: vec!["apikey:create".into()],
            redirect: RedirectPreference::Ephemeral,
            extra_authorize_params: vec![],
            authorize_callback_param: false,
            authorize_minimal: false,
            token_encoding: TokenEncoding::Form,
            token_extra_fields: vec![],
            token_headers: vec![],
            response_field: TokenResponseField::ApiKey,
            device_extra_fields: vec![],
            device_headers: vec![],
            device_poll_padding_ms: 0,
            device_default_interval_secs: 5,
            account_base_url: None,
            account_extra_headers: vec![],
        }],
        "digitalocean" => vec![OAuthPreset {
            info: info(
                "browser",
                "Login with DigitalOcean",
                "Sign in with your DigitalOcean account to access GenAI inference.",
                "pkce",
                Some("https://cloud.digitalocean.com/v1/oauth/authorize"),
                Some("https://cloud.digitalocean.com/v1/oauth/token"),
                None,
            ),
            client_id: Some("b1a6c5158156caac821fd1b30253ca8acb52454a48fa744420e41889cb589f82".into()),
            scopes: vec!["genai:read".into(), "inference:query".into()],
            redirect: RedirectPreference::Fixed {
                host: "localhost",
                ports: vec![1456],
                path: "/auth/callback",
            },
            extra_authorize_params: vec![],
            authorize_callback_param: false,
            authorize_minimal: false,
            token_encoding: TokenEncoding::Form,
            token_extra_fields: vec![],
            token_headers: vec![],
            response_field: TokenResponseField::AccessToken,
            device_extra_fields: vec![],
            device_headers: vec![],
            device_poll_padding_ms: 0,
            device_default_interval_secs: 5,
            account_base_url: None,
            account_extra_headers: vec![],
        }],
        // No verified standalone OAuth in the reference opencode checkout: API key only.
        _ => vec![],
    };
    let mut presets = presets;
    if is_codex_alias {
        for p in &mut presets {
            p.account_base_url = Some("https://chatgpt.com/backend-api/codex".into());
        }
    }
    presets
}

/// Public preset list for `GET /api/oauth/presets?provider_id=<id>`.
pub fn oauth_presets_for(provider_id: &str) -> Vec<OAuthPresetInfo> {
    oauth_presets_full_for(provider_id)
        .into_iter()
        .map(|p| p.info)
        .collect()
}

pub fn find_preset(provider_id: &str, method_id: &str) -> Option<OAuthPreset> {
    oauth_presets_full_for(provider_id)
        .into_iter()
        .find(|p| p.info.method_id.eq_ignore_ascii_case(method_id.trim()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn openrouter_preset_is_pkce_key_exchange_with_verified_urls() {
        let presets = oauth_presets_for("openrouter");
        assert_eq!(presets.len(), 1);
        let p = &presets[0];
        assert_eq!(p.method_id, "openrouter-pkce");
        assert_eq!(p.label, "Sign in with OpenRouter");
        assert_eq!(p.flow, "pkce-key-exchange");
        assert_eq!(p.authorize_url.as_deref(), Some("https://openrouter.ai/auth"));
        assert_eq!(p.token_url.as_deref(), Some("https://openrouter.ai/api/v1/auth/keys"));
        assert_eq!(p.device_url, None);
        let full = find_preset("openrouter", "openrouter-pkce").unwrap();
        assert_eq!(full.response_field, TokenResponseField::Key);
        assert_eq!(full.token_encoding, TokenEncoding::Json);
    }

    #[test]
    fn github_copilot_preset_is_device_with_verified_client_and_urls() {
        let presets = oauth_presets_for("github-copilot");
        assert_eq!(presets.len(), 1);
        let p = &presets[0];
        assert_eq!(p.method_id, "device");
        assert_eq!(p.flow, "device");
        assert_eq!(p.device_url.as_deref(), Some("https://github.com/login/device/code"));
        assert_eq!(p.token_url.as_deref(), Some("https://github.com/login/oauth/access_token"));
        let full = find_preset("github-copilot", "device").unwrap();
        assert_eq!(full.client_id.as_deref(), Some("Ov23li8tweQw6odWQebz"));
        assert_eq!(full.scopes, vec!["read:user"]);
        assert_eq!(full.account_base_url.as_deref(), Some("https://api.githubcopilot.com"));
    }

    #[test]
    fn openai_aliases_share_presets_and_codex_sets_base_url() {
        for alias in ["openai", "openai-codex", "openai-chatgpt"] {
            let presets = oauth_presets_for(alias);
            assert!(presets.iter().any(|p| p.method_id == "chatgpt-browser"));
        }
        let full = find_preset("openai-codex", "chatgpt-browser").unwrap();
        assert_eq!(full.account_base_url.as_deref(), Some("https://chatgpt.com/backend-api/codex"));
        assert_eq!(find_preset("openai", "chatgpt-browser").unwrap().account_base_url.as_deref(), Some("https://chatgpt.com/backend-api/codex"));
        assert_eq!(find_preset("openai-chatgpt", "chatgpt-browser").unwrap().account_base_url.as_deref(), Some("https://chatgpt.com/backend-api/codex"));
    }

    #[test]
    fn unverified_providers_have_no_oauth_presets() {
        for pid in ["anthropic", "opencode", "google-ai-plan", "litellm", "snowflake-cortex", "ollama"] {
            assert!(oauth_presets_for(pid).is_empty(), "unexpected preset for {pid}");
        }
    }
}
