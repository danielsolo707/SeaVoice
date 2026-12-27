//! Multi-account Windows DPAPI Vault v2, custom OpenAI/Anthropic-compatible provider CRUD,
//! env-var auto-detection, cooldown-based account rotation, and sanitized config export/import.
//! Losslessly migrates legacy `vault.json` v1 into `vault.v2.json` with a backup.

use crate::classify::{ErrorKind, RateLimitInfo};
use crate::schema::canonical_provider_alias;
use crate::secret::key_hint;
use base64::Engine;
use engine_native_win::{dpapi_protect, dpapi_unprotect, os_random_bytes};
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn new_id(prefix: &str) -> String {
    let bytes = os_random_bytes(8).unwrap_or_else(|_| {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        nanos.to_le_bytes()[..8].to_vec()
    });
    format!("{prefix}_{}", hex::encode(bytes))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum AuthKind {
    ApiKey,
    Oauth,
    AwsSigv4,
    GoogleAdc,
    External,
}

impl Default for AuthKind {
    fn default() -> Self {
        Self::ApiKey
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct DefaultModelsByRole {
    #[serde(default)]
    pub translation: Option<String>,
    #[serde(default)]
    pub asr: Option<String>,
    #[serde(default)]
    pub speech: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OAuthTokenData {
    pub access: String,
    #[serde(default)]
    pub refresh: String,
    #[serde(default)]
    pub expires_at_ms: u64,
    #[serde(default)]
    pub rejected: bool,
    #[serde(default)]
    pub account_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredAccount {
    id: String,
    provider_id: String,
    label: String,
    #[serde(default)]
    auth_kind: AuthKind,
    #[serde(default)]
    active: bool,
    #[serde(default)]
    api_key_enc_b64: String,
    #[serde(default)]
    oauth_enc_b64: Option<String>,
    #[serde(default)]
    key_hint: String,
    #[serde(default)]
    base_url: Option<String>,
    #[serde(default)]
    auth_header_mode: Option<String>,
    #[serde(default)]
    setup_vars_enc_b64: Option<String>,
    #[serde(default)]
    extra_headers_enc_b64: Option<String>,
    #[serde(default)]
    default_models: DefaultModelsByRole,
    #[serde(default)]
    status: String, // "untested" | "ok" | "error" | "invalidated"
    #[serde(default)]
    last_tested_at: Option<u64>,
    #[serde(default)]
    last_latency_ms: Option<u64>,
    #[serde(default)]
    last_error: Option<String>,
    #[serde(default)]
    last_error_kind: Option<String>,
    #[serde(default)]
    rate_limit: Option<RateLimitInfo>,
    created_at: u64,
    updated_at: u64,
}

/// Safe public view of an account (never contains plaintext secrets!).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountSummary {
    pub id: String,
    pub provider_id: String,
    pub label: String,
    pub auth_kind: AuthKind,
    pub active: bool,
    pub has_key: bool,
    pub key_hint: String,
    pub base_url: Option<String>,
    pub auth_header_mode: Option<String>,
    pub setup_var_keys: Vec<String>,
    pub extra_header_keys: Vec<String>,
    pub default_models: DefaultModelsByRole,
    pub status: String,
    pub last_tested_at: Option<u64>,
    pub last_latency_ms: Option<u64>,
    pub last_error: Option<String>,
    pub last_error_kind: Option<String>,
    pub rate_limit: Option<RateLimitInfo>,
    pub cooldown_until: Option<u64>,
    pub oauth_rejected: bool,
    pub created_at: u64,
    pub updated_at: u64,
}

/// Decrypted credential returned strictly inside backend execution paths.
#[derive(Debug, Clone)]
pub struct ResolvedCredential {
    pub account_id: Option<String>,
    pub source: String, // "vault" | "env" | "oauth" | "local" | "custom"
    pub provider_id: String,
    pub label: String,
    pub auth_kind: AuthKind,
    pub api_key: String,
    pub oauth: Option<OAuthTokenData>,
    pub base_url: Option<String>,
    pub auth_header_mode: Option<String>,
    pub setup_vars: BTreeMap<String, String>,
    pub extra_headers: BTreeMap<String, String>,
    pub default_models: DefaultModelsByRole,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountUpsertReq {
    #[serde(default)]
    pub id: Option<String>,
    pub provider_id: String,
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub auth_kind: Option<AuthKind>,
    /// Empty string keeps the existing key during edit unless `clear_key` is true.
    #[serde(default)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub clear_key: bool,
    #[serde(default)]
    pub base_url: Option<String>,
    #[serde(default)]
    pub auth_header_mode: Option<String>,
    #[serde(default)]
    pub setup_vars: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub extra_headers: Option<BTreeMap<String, String>>,
    #[serde(default)]
    pub default_models: Option<DefaultModelsByRole>,
    #[serde(default)]
    pub activate: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomModelDef {
    pub id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default = "default_chat_str")]
    pub model_type: String,
    #[serde(default)]
    pub context_limit: Option<u64>,
    #[serde(default)]
    pub output_limit: Option<u64>,
    #[serde(default)]
    pub input_cost_per_million: Option<f64>,
    #[serde(default)]
    pub output_cost_per_million: Option<f64>,
    #[serde(default)]
    pub temperature: Option<bool>,
}

fn default_chat_str() -> String {
    "chat".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomProviderDef {
    pub id: String,
    pub name: String,
    /// `"chat-completions"` | `"responses"` | `"messages"` | `"generate-content"` | `"transcriptions"`
    #[serde(default = "default_oai_proto")]
    pub protocol: String,
    pub base_url: String,
    /// `"bearer"` | `"x-api-key"` | `"api-key"` | `"token"` | `"none"`
    #[serde(default = "default_bearer_str")]
    pub auth_header_mode: String,
    #[serde(default)]
    pub extra_headers: BTreeMap<String, String>,
    /// Extra JSON fields merged into outbound request bodies (e.g. `{"reasoning":{"effort":"none"}}`).
    #[serde(default)]
    pub extra_body: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    pub models: Vec<CustomModelDef>,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default)]
    pub updated_at: u64,
}

fn default_oai_proto() -> String {
    "chat-completions".into()
}
fn default_bearer_str() -> String {
    "bearer".into()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct WireCustomProvider {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default = "default_oai_proto")]
    protocol: String,
    #[serde(default)]
    base_url: String,
    #[serde(default = "default_bearer_str")]
    auth_header_mode: String,
    #[serde(default)]
    extra_headers: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    extra_headers_enc_b64: Option<String>,
    #[serde(default)]
    extra_body: BTreeMap<String, serde_json::Value>,
    #[serde(default)]
    models: Vec<CustomModelDef>,
    #[serde(default)]
    created_at: u64,
    #[serde(default)]
    updated_at: u64,
}

fn default_v2() -> u32 {
    2
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultV2FileDisk {
    #[serde(default = "default_v2")]
    version: u32,
    #[serde(default)]
    accounts: Vec<StoredAccount>,
    #[serde(default)]
    custom_providers: Vec<WireCustomProvider>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct VaultV2File {
    version: u32,
    #[serde(default)]
    accounts: Vec<StoredAccount>,
    #[serde(default)]
    custom_providers: Vec<CustomProviderDef>,
}

fn wire_from_custom(cp: &CustomProviderDef) -> Result<WireCustomProvider, String> {
    let mut plain = BTreeMap::new();
    let mut sensitive = BTreeMap::new();
    for (k, v) in &cp.extra_headers {
        if crate::secret::is_sensitive_header(k) {
            sensitive.insert(k.clone(), v.clone());
        } else {
            plain.insert(k.clone(), v.clone());
        }
    }
    Ok(WireCustomProvider {
        id: cp.id.clone(),
        name: cp.name.clone(),
        protocol: cp.protocol.clone(),
        base_url: cp.base_url.clone(),
        auth_header_mode: cp.auth_header_mode.clone(),
        extra_headers: plain,
        extra_headers_enc_b64: encrypt_map(&sensitive)?,
        extra_body: cp.extra_body.clone(),
        models: cp.models.clone(),
        created_at: cp.created_at,
        updated_at: cp.updated_at,
    })
}

fn custom_from_wire(w: WireCustomProvider) -> CustomProviderDef {
    let mut headers = w.extra_headers;
    if w.extra_headers_enc_b64
        .as_deref()
        .is_some_and(|s| !s.is_empty())
    {
        for (k, v) in decrypt_map(w.extra_headers_enc_b64.as_deref()) {
            headers.retain(|hk, _| !hk.eq_ignore_ascii_case(&k));
            headers.insert(k, v);
        }
    }
    CustomProviderDef {
        id: w.id,
        name: w.name,
        protocol: w.protocol,
        base_url: w.base_url,
        auth_header_mode: w.auth_header_mode,
        extra_headers: headers,
        extra_body: w.extra_body,
        models: w.models,
        created_at: w.created_at,
        updated_at: w.updated_at,
    }
}

fn merge_preserved_sensitive_headers(
    existing: &BTreeMap<String, String>,
    incoming: &mut BTreeMap<String, String>,
) {
    let existing_sensitive: Vec<(String, String)> = existing
        .iter()
        .filter(|(k, _)| crate::secret::is_sensitive_header(k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    for (key, old_value) in existing_sensitive {
        let matching_keys: Vec<String> = incoming
            .keys()
            .filter(|ik| ik.eq_ignore_ascii_case(&key))
            .cloned()
            .collect();
        let mut new_value: Option<String> = None;
        for ik in matching_keys {
            if let Some(v) = incoming.remove(&ik) {
                let vt = v.trim();
                if !vt.is_empty() && vt != crate::secret::REDACTED {
                    new_value = Some(v);
                }
            }
        }
        incoming.insert(key, new_value.unwrap_or(old_value));
    }
}

fn drop_placeholder_sensitive_headers(headers: &mut BTreeMap<String, String>) {
    headers.retain(|k, v| {
        if crate::secret::is_sensitive_header(k) {
            let vt = v.trim();
            !vt.is_empty() && vt != crate::secret::REDACTED
        } else {
            true
        }
    });
}

impl Default for VaultV2File {
    fn default() -> Self {
        Self {
            version: 2,
            accounts: Vec::new(),
            custom_providers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SanitizedExport {
    pub schema: String,
    pub exported_at: u64,
    pub custom_providers: Vec<CustomProviderDef>,
    pub provider_defaults: Vec<ExportedProviderMeta>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExportedProviderMeta {
    pub provider_id: String,
    pub label: String,
    pub base_url: Option<String>,
    pub auth_header_mode: Option<String>,
    pub default_models: DefaultModelsByRole,
}

fn encrypt_bytes(plain: &[u8]) -> Result<String, String> {
    let enc = dpapi_protect(plain).map_err(|e| e.to_string())?;
    Ok(base64::engine::general_purpose::STANDARD.encode(enc))
}

fn decrypt_bytes(b64: &str) -> Result<Vec<u8>, String> {
    if b64.is_empty() {
        return Ok(Vec::new());
    }
    let raw = base64::engine::general_purpose::STANDARD
        .decode(b64)
        .map_err(|e| e.to_string())?;
    dpapi_unprotect(&raw).map_err(|e| e.to_string())
}

fn encrypt_map(map: &BTreeMap<String, String>) -> Result<Option<String>, String> {
    if map.is_empty() {
        return Ok(None);
    }
    let json = serde_json::to_vec(map).map_err(|e| e.to_string())?;
    Ok(Some(encrypt_bytes(&json)?))
}

fn decrypt_map(enc: Option<&str>) -> BTreeMap<String, String> {
    let Some(b64) = enc.filter(|s| !s.is_empty()) else {
        return BTreeMap::new();
    };
    decrypt_bytes(b64)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

pub struct VaultV2 {
    v2_path: PathBuf,
    v1_path: PathBuf,
    lock: Mutex<()>,
    /// Per-account temporary cooldown epoch seconds after 429/402.
    cooldowns: Mutex<HashMap<String, u64>>,
}

impl VaultV2 {
    pub fn open(data_dir: &Path) -> Self {
        let v2_path = data_dir.join("vault.v2.json");
        let v1_path = data_dir.join("vault.json");
        let vault = Self {
            v2_path,
            v1_path,
            lock: Mutex::new(()),
            cooldowns: Mutex::new(HashMap::new()),
        };
        let _ = vault.migrate_v1_if_needed();
        vault
    }

    fn load_file(&self) -> VaultV2File {
        if !self.v2_path.is_file() {
            return VaultV2File::default();
        }
        std::fs::read_to_string(&self.v2_path)
            .ok()
            .and_then(|s| serde_json::from_str::<VaultV2FileDisk>(&s).ok())
            .map(|disk| VaultV2File {
                version: disk.version,
                accounts: disk.accounts,
                custom_providers: disk
                    .custom_providers
                    .into_iter()
                    .map(custom_from_wire)
                    .collect(),
            })
            .unwrap_or_default()
    }

    fn save_file(&self, file: &VaultV2File) -> Result<(), String> {
        if let Some(parent) = self.v2_path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let tmp = self
            .v2_path
            .with_extension(format!("v2.tmp.{}", std::process::id()));
        let disk = VaultV2FileDisk {
            version: file.version,
            accounts: file.accounts.clone(),
            custom_providers: file
                .custom_providers
                .iter()
                .map(wire_from_custom)
                .collect::<Result<Vec<_>, _>>()?,
        };
        let text = serde_json::to_string_pretty(&disk).map_err(|e| e.to_string())?;
        std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
        std::fs::rename(&tmp, &self.v2_path).map_err(|e| e.to_string())?;
        Ok(())
    }

    /// Lossless one-time migration from legacy `vault.json` (preserves backup copy!).
    fn migrate_v1_if_needed(&self) -> Result<usize, String> {
        let _g = self.lock.lock();
        if self.v2_path.is_file() || !self.v1_path.is_file() {
            return Ok(0);
        }
        let txt = std::fs::read_to_string(&self.v1_path).map_err(|e| e.to_string())?;
        let raw_v1: BTreeMap<String, serde_json::Value> =
            serde_json::from_str(&txt).map_err(|e| e.to_string())?;
        if raw_v1.is_empty() {
            return Ok(0);
        }
        let backup = self.v1_path.with_file_name("vault.v1.bak.json");
        if !backup.is_file() {
            let _ = std::fs::copy(&self.v1_path, &backup);
        }
        let now = unix_now();
        let mut out = VaultV2File::default();
        let mut migrated = 0usize;
        for (pid_raw, rec) in raw_v1 {
            let pid = canonical_provider_alias(&pid_raw);
            let b64 = rec["api_key_enc_b64"].as_str().unwrap_or("").to_string();
            let plain = decrypt_bytes(&b64)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default();
            let base_url = rec["base_url"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from);
            let def_m = rec["default_model"]
                .as_str()
                .filter(|s| !s.is_empty())
                .map(String::from);
            out.accounts.push(StoredAccount {
                id: new_id("acc"),
                provider_id: pid,
                label: "Default".into(),
                auth_kind: AuthKind::ApiKey,
                active: true,
                api_key_enc_b64: b64,
                oauth_enc_b64: None,
                key_hint: key_hint(&plain),
                base_url,
                auth_header_mode: None,
                setup_vars_enc_b64: None,
                extra_headers_enc_b64: None,
                default_models: DefaultModelsByRole {
                    translation: def_m,
                    ..Default::default()
                },
                status: "untested".into(),
                last_tested_at: None,
                last_latency_ms: None,
                last_error: None,
                last_error_kind: None,
                rate_limit: None,
                created_at: now,
                updated_at: now,
            });
            migrated += 1;
        }
        self.save_file(&out)?;
        Ok(migrated)
    }

    fn to_summary(&self, a: &StoredAccount) -> AccountSummary {
        let now = unix_now();
        let cd = self
            .cooldowns
            .lock()
            .get(&a.id)
            .copied()
            .filter(|&until| until > now);
        let oauth_rejected = a
            .oauth_enc_b64
            .as_deref()
            .and_then(|b| decrypt_bytes(b).ok())
            .and_then(|raw| serde_json::from_slice::<OAuthTokenData>(&raw).ok())
            .is_some_and(|t| t.rejected);
        let setup_var_keys: Vec<String> = decrypt_map(a.setup_vars_enc_b64.as_deref())
            .into_keys()
            .collect();
        let extra_header_keys: Vec<String> = decrypt_map(a.extra_headers_enc_b64.as_deref())
            .into_keys()
            .collect();
        AccountSummary {
            id: a.id.clone(),
            provider_id: a.provider_id.clone(),
            label: a.label.clone(),
            auth_kind: a.auth_kind.clone(),
            active: a.active,
            has_key: !a.api_key_enc_b64.is_empty() || a.oauth_enc_b64.is_some(),
            key_hint: a.key_hint.clone(),
            base_url: a.base_url.clone(),
            auth_header_mode: a.auth_header_mode.clone(),
            setup_var_keys,
            extra_header_keys,
            default_models: a.default_models.clone(),
            status: a.status.clone(),
            last_tested_at: a.last_tested_at,
            last_latency_ms: a.last_latency_ms,
            last_error: a.last_error.clone(),
            last_error_kind: a.last_error_kind.clone(),
            rate_limit: a.rate_limit.clone(),
            cooldown_until: cd,
            oauth_rejected,
            created_at: a.created_at,
            updated_at: a.updated_at,
        }
    }

    pub fn list_accounts(&self, provider_id: Option<&str>) -> Vec<AccountSummary> {
        let _g = self.lock.lock();
        let file = self.load_file();
        let filter = provider_id.map(canonical_provider_alias);
        file.accounts
            .iter()
            .filter(|a| filter.as_deref().is_none_or(|p| a.provider_id == p))
            .map(|a| self.to_summary(a))
            .collect()
    }

    pub fn connected_provider_ids(&self) -> Vec<String> {
        let _g = self.lock.lock();
        let mut ids: Vec<String> = self
            .load_file()
            .accounts
            .into_iter()
            .map(|a| a.provider_id)
            .collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Create or update an account. CRITICAL FIX: passing `api_key: None` or `""` during edit
    /// NEVER wipes an existing saved key (only `clear_key: true` clears it!).
    pub fn upsert_account(&self, req: AccountUpsertReq) -> Result<AccountSummary, String> {
        let _g = self.lock.lock();
        let mut file = self.load_file();
        let now = unix_now();
        let pid = canonical_provider_alias(&req.provider_id);
        let activate = req.activate.unwrap_or(true);

        if let Some(existing_id) = req.id.as_deref().filter(|s| !s.is_empty()) {
            let idx = file
                .accounts
                .iter()
                .position(|a| a.id == existing_id)
                .ok_or_else(|| format!("Account '{existing_id}' not found"))?;
            let acc_pid = file.accounts[idx].provider_id.clone();
            if acc_pid != pid {
                return Err(format!(
                    "Account '{existing_id}' belongs to provider '{acc_pid}', not '{pid}'"
                ));
            }
            let explicit_activate = req.activate == Some(true);
            if explicit_activate {
                for a in &mut file.accounts {
                    if a.provider_id == acc_pid {
                        a.active = false;
                    }
                }
            }
            let acc = &mut file.accounts[idx];
            if let Some(lbl) = req.label.filter(|s| !s.trim().is_empty()) {
                acc.label = lbl.trim().to_string();
            }
            if let Some(ak) = req.auth_kind {
                acc.auth_kind = ak;
            }
            if req.clear_key {
                acc.api_key_enc_b64.clear();
                acc.key_hint.clear();
            } else if let Some(new_key) = req
                .api_key
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                acc.api_key_enc_b64 = encrypt_bytes(new_key.as_bytes())?;
                acc.key_hint = key_hint(new_key);
                acc.status = "untested".into();
                acc.last_error = None;
                acc.last_error_kind = None;
            }
            if req.base_url.is_some() {
                acc.base_url = req
                    .base_url
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| s.trim().to_string());
            }
            if req.auth_header_mode.is_some() {
                acc.auth_header_mode = req.auth_header_mode.filter(|s| !s.trim().is_empty());
            }
            if let Some(sv) = req.setup_vars {
                // Keep existing setup_var secrets when blank value sent.
                let mut merged = decrypt_map(acc.setup_vars_enc_b64.as_deref());
                for (k, v) in sv {
                    if !v.trim().is_empty() {
                        merged.insert(k, v.trim().to_string());
                    }
                }
                acc.setup_vars_enc_b64 = encrypt_map(&merged)?;
            }
            if let Some(eh) = req.extra_headers {
                let mut merged = decrypt_map(acc.extra_headers_enc_b64.as_deref());
                for (k, v) in eh {
                    let kt = k.trim();
                    if kt.is_empty() {
                        continue;
                    }
                    if v.trim().is_empty() {
                        merged.remove(kt);
                    } else {
                        merged.insert(kt.to_string(), v.trim().to_string());
                    }
                }
                acc.extra_headers_enc_b64 = encrypt_map(&merged)?;
            }
            if let Some(dm) = req.default_models {
                if dm.translation.is_some() {
                    acc.default_models.translation = dm.translation;
                }
                if dm.asr.is_some() {
                    acc.default_models.asr = dm.asr;
                }
                if dm.speech.is_some() {
                    acc.default_models.speech = dm.speech;
                }
            }
            if explicit_activate {
                acc.active = true;
            }
            acc.updated_at = now;
            let summary = self.to_summary(acc);
            self.save_file(&file)?;
            return Ok(summary);
        }

        // Creating a new account.
        let count_existing = file
            .accounts
            .iter()
            .filter(|a| a.provider_id == pid)
            .count();
        let make_active = activate || count_existing == 0;
        if make_active {
            for a in &mut file.accounts {
                if a.provider_id == pid {
                    a.active = false;
                }
            }
        }
        let raw_key = req.api_key.as_deref().map(str::trim).unwrap_or("");
        let api_key_enc_b64 = if raw_key.is_empty() {
            String::new()
        } else {
            encrypt_bytes(raw_key.as_bytes())?
        };
        let label = req
            .label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| {
                if count_existing == 0 {
                    "Default".into()
                } else {
                    format!("Account {}", count_existing + 1)
                }
            });
        let setup_vars_enc_b64 = match req.setup_vars {
            Some(m) => encrypt_map(
                &m.into_iter()
                    .filter(|(_, v)| !v.trim().is_empty())
                    .collect(),
            )?,
            None => None,
        };
        let extra_headers_enc_b64 = match req.extra_headers {
            Some(m) => encrypt_map(
                &m.into_iter()
                    .filter(|(k, v)| !k.trim().is_empty() && !v.trim().is_empty())
                    .collect(),
            )?,
            None => None,
        };
        let acc = StoredAccount {
            id: new_id("acc"),
            provider_id: pid,
            label,
            auth_kind: req.auth_kind.unwrap_or(AuthKind::ApiKey),
            active: make_active,
            api_key_enc_b64,
            oauth_enc_b64: None,
            key_hint: key_hint(raw_key),
            base_url: req
                .base_url
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().to_string()),
            auth_header_mode: req.auth_header_mode.filter(|s| !s.trim().is_empty()),
            setup_vars_enc_b64,
            extra_headers_enc_b64,
            default_models: req.default_models.unwrap_or_default(),
            status: "untested".into(),
            last_tested_at: None,
            last_latency_ms: None,
            last_error: None,
            last_error_kind: None,
            rate_limit: None,
            created_at: now,
            updated_at: now,
        };
        let summary = self.to_summary(&acc);
        file.accounts.push(acc);
        self.save_file(&file)?;
        Ok(summary)
    }

    /// Store or refresh an OAuth token inside the vault (encrypted with DPAPI).
    pub fn save_oauth_account(
        &self,
        provider_id: &str,
        account_id: Option<&str>,
        label: Option<&str>,
        token: &OAuthTokenData,
    ) -> Result<AccountSummary, String> {
        self.save_oauth_account_inner(provider_id, account_id, label, token, None, None)
    }

    /// Save a freshly authorized OAuth account together with provider-specific request
    /// metadata (`base_url`, `extra_headers`, `bearer` auth header mode) required by
    /// preset-driven sign-ins such as OpenRouter / GitHub Copilot / ChatGPT Codex.
    pub fn save_oauth_account_with_meta(
        &self,
        provider_id: &str,
        label: Option<&str>,
        token: &OAuthTokenData,
        base_url: Option<&str>,
        extra_headers: Option<&HashMap<String, String>>,
    ) -> Result<AccountSummary, String> {
        self.save_oauth_account_inner(provider_id, None, label, token, base_url, extra_headers)
    }

    fn save_oauth_account_inner(
        &self,
        provider_id: &str,
        account_id: Option<&str>,
        label: Option<&str>,
        token: &OAuthTokenData,
        base_url: Option<&str>,
        extra_headers: Option<&HashMap<String, String>>,
    ) -> Result<AccountSummary, String> {
        let _g = self.lock.lock();
        let mut file = self.load_file();
        let now = unix_now();
        let pid = canonical_provider_alias(provider_id);
        let enc_tok = encrypt_bytes(&serde_json::to_vec(token).map_err(|e| e.to_string())?)?;
        let enc_headers = match extra_headers {
            Some(h) if !h.is_empty() => Some(encrypt_bytes(
                &serde_json::to_vec(h).map_err(|e| e.to_string())?,
            )?),
            _ => None,
        };
        let hint = if token.rejected {
            "re-auth required".into()
        } else if !token.access.is_empty() {
            key_hint(&token.access)
        } else {
            String::new()
        };
        let status = if token.rejected { "invalidated" } else { "ok" }.to_string();

        if let Some(aid) = account_id {
            if let Some(acc) = file.accounts.iter_mut().find(|a| a.id == aid) {
                acc.auth_kind = AuthKind::Oauth;
                acc.oauth_enc_b64 = Some(enc_tok);
                acc.key_hint = hint;
                acc.status = status;
                acc.updated_at = now;
                let s = self.to_summary(acc);
                self.save_file(&file)?;
                return Ok(s);
            }
        }
        for a in &mut file.accounts {
            if a.provider_id == pid {
                a.active = false;
            }
        }
        let acc = StoredAccount {
            id: new_id("acc"),
            provider_id: pid,
            label: label
                .map(String::from)
                .or_else(|| token.account_label.clone())
                .unwrap_or_else(|| "OAuth Account".into()),
            auth_kind: AuthKind::Oauth,
            active: true,
            api_key_enc_b64: String::new(),
            oauth_enc_b64: Some(enc_tok),
            key_hint: hint,
            base_url: base_url
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.trim().to_string()),
            auth_header_mode: Some("bearer".into()),
            setup_vars_enc_b64: None,
            extra_headers_enc_b64: enc_headers,
            default_models: DefaultModelsByRole::default(),
            status,
            last_tested_at: None,
            last_latency_ms: None,
            last_error: None,
            last_error_kind: None,
            rate_limit: None,
            created_at: now,
            updated_at: now,
        };
        let s = self.to_summary(&acc);
        file.accounts.push(acc);
        self.save_file(&file)?;
        Ok(s)
    }

    pub fn activate_account(&self, account_id: &str) -> Result<AccountSummary, String> {
        let _g = self.lock.lock();
        let mut file = self.load_file();
        let pid = file
            .accounts
            .iter()
            .find(|a| a.id == account_id)
            .map(|a| a.provider_id.clone())
            .ok_or_else(|| format!("Account '{account_id}' not found"))?;
        let mut chosen = None;
        for a in &mut file.accounts {
            if a.provider_id == pid {
                a.active = a.id == account_id;
                if a.active {
                    a.updated_at = unix_now();
                    chosen = Some(self.to_summary(a));
                }
            }
        }
        self.save_file(&file)?;
        chosen.ok_or_else(|| "Account disappeared".into())
    }

    /// Delete an account; if it was active, atomically fail over to the newest sibling account.
    pub fn remove_account(&self, account_id: &str) -> Result<(bool, Option<String>), String> {
        let _g = self.lock.lock();
        let mut file = self.load_file();
        let Some(pos) = file.accounts.iter().position(|a| a.id == account_id) else {
            return Ok((false, None));
        };
        let removed = file.accounts.remove(pos);
        self.cooldowns.lock().remove(account_id);
        let mut replacement = None;
        if removed.active {
            if let Some(next) = file
                .accounts
                .iter_mut()
                .rev()
                .find(|a| a.provider_id == removed.provider_id)
            {
                next.active = true;
                replacement = Some(next.id.clone());
            }
        }
        self.save_file(&file)?;
        Ok((true, replacement))
    }

    pub fn remove_provider(&self, provider_id: &str) -> Result<bool, String> {
        let _g = self.lock.lock();
        let pid = canonical_provider_alias(provider_id);
        let mut file = self.load_file();
        let before = file.accounts.len();
        file.accounts.retain(|a| a.provider_id != pid);
        let removed = file.accounts.len() != before;
        if removed {
            self.save_file(&file)?;
        }
        Ok(removed)
    }

    /// Record health check / live call result on an account (updates status + rate-limit snapshot).
    pub fn record_account_health(
        &self,
        account_id: &str,
        ok: bool,
        latency_ms: Option<u64>,
        err_kind: Option<ErrorKind>,
        err_msg: Option<&str>,
        rate_limit: Option<RateLimitInfo>,
        cooldown_secs: Option<u64>,
    ) {
        if let Some(cd) = cooldown_secs.filter(|&s| s > 0) {
            self.cooldowns
                .lock()
                .insert(account_id.to_string(), unix_now() + cd);
        } else if ok {
            self.cooldowns.lock().remove(account_id);
        }
        let _g = self.lock.lock();
        let mut file = self.load_file();
        if let Some(acc) = file.accounts.iter_mut().find(|a| a.id == account_id) {
            acc.last_tested_at = Some(unix_now());
            acc.last_latency_ms = latency_ms;
            if ok {
                acc.status = "ok".into();
                acc.last_error = None;
                acc.last_error_kind = None;
            } else {
                acc.status = if err_kind == Some(ErrorKind::Authentication)
                    && acc.auth_kind == AuthKind::Oauth
                {
                    "invalidated".into()
                } else {
                    "error".into()
                };
                acc.last_error = err_msg.map(|m| crate::secret::redact_and_truncate(m, 512));
                acc.last_error_kind = err_kind.map(|k| k.as_str().to_string());
            }
            if rate_limit.is_some() {
                acc.rate_limit = rate_limit;
            }
            let _ = self.save_file(&file);
        }
    }

    /// Resolve all usable credentials for `provider_id`, ordered with active non-cooled-down
    /// account first, then backup accounts (for automatic 429/402 rotation!), then env var.
    pub fn resolve_candidates(
        &self,
        provider_id: &str,
        env_keys: &[String],
        allow_env: bool,
    ) -> Vec<ResolvedCredential> {
        let pid = canonical_provider_alias(provider_id);
        let now = unix_now();
        let cds = self.cooldowns.lock().clone();
        let file = self.load_file();

        let mut matching: Vec<&StoredAccount> = file
            .accounts
            .iter()
            .filter(|a| a.provider_id == pid)
            .collect();
        // Sort: active & not-in-cooldown first, then non-in-cooldown backups, then cooled-down.
        matching.sort_by_key(|a| {
            let cooled = cds.get(&a.id).is_some_and(|&u| u > now);
            (u8::from(cooled), u8::from(!a.active))
        });

        let mut out = Vec::new();
        for a in matching {
            let oauth = a
                .oauth_enc_b64
                .as_deref()
                .and_then(|b| decrypt_bytes(b).ok())
                .and_then(|raw| serde_json::from_slice::<OAuthTokenData>(&raw).ok());
            // Never silently bypass a rejected OAuth account onto a different account or key.
            if oauth.as_ref().is_some_and(|t| t.rejected) && a.active {
                out.push(ResolvedCredential {
                    account_id: Some(a.id.clone()),
                    source: "oauth".into(),
                    provider_id: a.provider_id.clone(),
                    label: a.label.clone(),
                    auth_kind: AuthKind::Oauth,
                    api_key: String::new(),
                    oauth,
                    base_url: a.base_url.clone(),
                    auth_header_mode: a.auth_header_mode.clone(),
                    setup_vars: decrypt_map(a.setup_vars_enc_b64.as_deref()),
                    extra_headers: decrypt_map(a.extra_headers_enc_b64.as_deref()),
                    default_models: a.default_models.clone(),
                });
                return out;
            }
            let api_key = if let Some(ref o) = oauth {
                o.access.clone()
            } else {
                decrypt_bytes(&a.api_key_enc_b64)
                    .ok()
                    .map(|b| String::from_utf8_lossy(&b).into_owned())
                    .unwrap_or_default()
            };
            out.push(ResolvedCredential {
                account_id: Some(a.id.clone()),
                source: if oauth.is_some() { "oauth" } else { "vault" }.into(),
                provider_id: a.provider_id.clone(),
                label: a.label.clone(),
                auth_kind: a.auth_kind.clone(),
                api_key,
                oauth,
                base_url: a.base_url.clone(),
                auth_header_mode: a.auth_header_mode.clone(),
                setup_vars: decrypt_map(a.setup_vars_enc_b64.as_deref()),
                extra_headers: decrypt_map(a.extra_headers_enc_b64.as_deref()),
                default_models: a.default_models.clone(),
            });
        }

        if out.is_empty() && allow_env {
            if let Some(env_cred) = detect_env_key(env_keys) {
                out.push(ResolvedCredential {
                    account_id: None,
                    source: "env".into(),
                    provider_id: pid,
                    label: format!("ENV: {}", env_cred.0),
                    auth_kind: AuthKind::ApiKey,
                    api_key: env_cred.1,
                    oauth: None,
                    base_url: None,
                    auth_header_mode: None,
                    setup_vars: BTreeMap::new(),
                    extra_headers: BTreeMap::new(),
                    default_models: DefaultModelsByRole::default(),
                });
            }
        }
        out
    }

    pub fn get_active_credential(
        &self,
        provider_id: &str,
        env_keys: &[String],
        allow_env: bool,
    ) -> Option<ResolvedCredential> {
        self.resolve_candidates(provider_id, env_keys, allow_env)
            .into_iter()
            .next()
    }

    pub fn get_account_credential(&self, account_id: &str) -> Option<ResolvedCredential> {
        let file = self.load_file();
        let a = file.accounts.into_iter().find(|x| x.id == account_id)?;
        let oauth = a
            .oauth_enc_b64
            .as_deref()
            .and_then(|b| decrypt_bytes(b).ok())
            .and_then(|raw| serde_json::from_slice::<OAuthTokenData>(&raw).ok());
        let api_key = if let Some(ref o) = oauth {
            o.access.clone()
        } else {
            decrypt_bytes(&a.api_key_enc_b64)
                .ok()
                .map(|b| String::from_utf8_lossy(&b).into_owned())
                .unwrap_or_default()
        };
        Some(ResolvedCredential {
            account_id: Some(a.id),
            source: if oauth.is_some() { "oauth" } else { "vault" }.into(),
            provider_id: a.provider_id,
            label: a.label,
            auth_kind: a.auth_kind,
            api_key,
            oauth,
            base_url: a.base_url,
            auth_header_mode: a.auth_header_mode,
            setup_vars: decrypt_map(a.setup_vars_enc_b64.as_deref()),
            extra_headers: decrypt_map(a.extra_headers_enc_b64.as_deref()),
            default_models: a.default_models,
        })
    }

    // ── Unlimited Custom Provider CRUD ──

    pub fn list_custom_providers(&self) -> Vec<CustomProviderDef> {
        let _g = self.lock.lock();
        self.load_file().custom_providers
    }

    pub fn get_custom_provider(&self, id: &str) -> Option<CustomProviderDef> {
        let _g = self.lock.lock();
        self.load_file()
            .custom_providers
            .into_iter()
            .find(|c| c.id == id)
    }

    pub fn upsert_custom_provider(
        &self,
        mut def: CustomProviderDef,
    ) -> Result<CustomProviderDef, String> {
        let _g = self.lock.lock();
        let now = unix_now();
        def.name = def.name.trim().to_string();
        def.base_url = def.base_url.trim().trim_end_matches('/').to_string();
        if def.name.is_empty() || def.base_url.is_empty() {
            return Err("Custom provider name and base_url are required".into());
        }
        if !def.base_url.starts_with("http://") && !def.base_url.starts_with("https://") {
            return Err("Custom provider base_url must start with http:// or https://".into());
        }
        if def.id.trim().is_empty() {
            let slug: String = def
                .name
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
                .collect::<String>()
                .trim_matches('-')
                .chars()
                .take(28)
                .collect();
            let slug = if slug.is_empty() {
                "relay".into()
            } else {
                slug
            };
            def.id = format!("custom-{slug}-{}", &new_id("p")[2..6]);
        }
        let mut file = self.load_file();
        if let Some(pos) = file.custom_providers.iter().position(|c| c.id == def.id) {
            // Preserve stored sensitive headers when the UI re-submits an edit without
            // them (GET responses omit secrets, so the form cannot echo them back).
            merge_preserved_sensitive_headers(
                &file.custom_providers[pos].extra_headers,
                &mut def.extra_headers,
            );
            drop_placeholder_sensitive_headers(&mut def.extra_headers);
            def.created_at = file.custom_providers[pos].created_at;
            def.updated_at = now;
            file.custom_providers[pos] = def.clone();
        } else {
            drop_placeholder_sensitive_headers(&mut def.extra_headers);
            def.created_at = now;
            def.updated_at = now;
            file.custom_providers.push(def.clone());
        }
        self.save_file(&file)?;
        Ok(def)
    }

    pub fn remove_custom_provider(&self, id: &str) -> Result<bool, String> {
        let _g = self.lock.lock();
        let mut file = self.load_file();
        let before = file.custom_providers.len();
        file.custom_providers.retain(|c| c.id != id);
        let removed = file.custom_providers.len() != before;
        if removed {
            file.accounts.retain(|a| a.provider_id != id);
            self.save_file(&file)?;
        }
        Ok(removed)
    }

    /// Export strictly non-secret configuration (custom providers + endpoint/model defaults).
    pub fn export_sanitized(&self) -> SanitizedExport {
        let _g = self.lock.lock();
        let file = self.load_file();
        SanitizedExport {
            schema: "seavoice.providers.v2".into(),
            exported_at: unix_now(),
            custom_providers: file
                .custom_providers
                .into_iter()
                .map(|mut cp| {
                    cp.extra_headers
                        .retain(|k, _| !crate::secret::is_sensitive_header(k));
                    cp
                })
                .collect(),
            provider_defaults: file
                .accounts
                .into_iter()
                .filter(|a| a.active)
                .map(|a| ExportedProviderMeta {
                    provider_id: a.provider_id,
                    label: a.label,
                    base_url: a.base_url,
                    auth_header_mode: a.auth_header_mode,
                    default_models: a.default_models,
                })
                .collect(),
        }
    }

    /// Import custom providers safely (never touches or overwrites stored API keys).
    pub fn import_sanitized(&self, cfg: SanitizedExport) -> Result<usize, String> {
        let mut count = 0usize;
        for cp in cfg.custom_providers {
            let mut safe = cp;
            // Strip any sensitive headers someone may have pasted into export JSON.
            safe.extra_headers
                .retain(|k, _| !crate::secret::is_sensitive_header(k));
            let _ = self.upsert_custom_provider(safe)?;
            count += 1;
        }
        Ok(count)
    }
}

/// Detect the first non-empty environment variable name + value from `models.dev`'s `env[]`.
pub fn detect_env_key(env_keys: &[String]) -> Option<(String, String)> {
    for k in env_keys {
        if let Ok(v) = std::env::var(k) {
            if !v.trim().is_empty() {
                return Some((k.clone(), v.trim().to_string()));
            }
        }
    }
    None
}

pub fn detected_env_names(env_keys: &[String]) -> Vec<String> {
    env_keys
        .iter()
        .filter(|k| std::env::var(k).is_ok_and(|v| !v.trim().is_empty()))
        .cloned()
        .collect()
}

/// Strictly read-only metadata peek for least-privilege consumers (such as the read-only MCP server).
/// Parses ONLY public `provider_id` identifiers from `vault.v2.json` without ever invoking DPAPI,
/// touching encrypted key blobs, reading environment variables, or migrating legacy files.
pub fn read_connected_provider_ids_readonly(data_dir: &Path) -> std::collections::HashSet<String> {
    #[derive(Deserialize)]
    struct PublicAccountRef {
        provider_id: String,
    }
    #[derive(Deserialize)]
    struct PublicVaultV2Ref {
        #[serde(default)]
        accounts: Vec<PublicAccountRef>,
    }
    let path = data_dir.join("vault.v2.json");
    let Ok(raw) = std::fs::read_to_string(path) else {
        return std::collections::HashSet::new();
    };
    let Ok(parsed) = serde_json::from_str::<PublicVaultV2Ref>(&raw) else {
        return std::collections::HashSet::new();
    };
    parsed
        .accounts
        .into_iter()
        .map(|a| canonical_provider_alias(&a.provider_id))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vault_v2_preserves_keys_rotates_accounts_and_migrates_v1() {
        let dir = std::env::temp_dir().join(format!("sv-vault-v2-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Seed legacy v1 vault with alias `moonshot`.
        let enc = encrypt_bytes(b"sk-legacy-moonshot-123456").unwrap();
        let v1 = serde_json::json!({
            "moonshot": {
                "provider_id": "moonshot",
                "base_url": "https://api.moonshot.ai/v1",
                "default_model": "kimi-k2",
                "api_key_enc_b64": enc
            }
        });
        std::fs::write(dir.join("vault.json"), v1.to_string()).unwrap();

        let vault = VaultV2::open(&dir);
        assert!(dir.join("vault.v1.bak.json").is_file());
        let accs = vault.list_accounts(Some("moonshotai"));
        assert_eq!(accs.len(), 1);
        assert_eq!(accs[0].key_hint, "sk-••••3456");

        // Editing base_url with EMPTY api_key must NOT wipe the stored secret!
        vault
            .upsert_account(AccountUpsertReq {
                id: Some(accs[0].id.clone()),
                provider_id: "moonshotai".into(),
                label: Some("Primary".into()),
                auth_kind: None,
                api_key: Some("".into()),
                clear_key: false,
                base_url: Some("https://api.moonshot.cn/v1".into()),
                auth_header_mode: None,
                setup_vars: None,
                extra_headers: None,
                default_models: None,
                activate: None,
            })
            .unwrap();
        let resolved = vault
            .get_active_credential("moonshotai", &[], false)
            .unwrap();
        assert_eq!(resolved.api_key, "sk-legacy-moonshot-123456");
        assert_eq!(
            resolved.base_url.as_deref(),
            Some("https://api.moonshot.cn/v1")
        );

        // Add backup account & verify cooldown rotation!
        let b2 = vault
            .upsert_account(AccountUpsertReq {
                id: None,
                provider_id: "moonshotai".into(),
                label: Some("Backup".into()),
                auth_kind: None,
                api_key: Some("sk-backup-99999999".into()),
                clear_key: false,
                base_url: None,
                auth_header_mode: None,
                setup_vars: None,
                extra_headers: None,
                default_models: None,
                activate: Some(false),
            })
            .unwrap();
        vault.record_account_health(
            &accs[0].id,
            false,
            Some(200),
            Some(ErrorKind::RateLimit),
            Some("429"),
            None,
            Some(60),
        );
        let cands = vault.resolve_candidates("moonshotai", &[], false);
        assert_eq!(cands[0].account_id.as_deref(), Some(b2.id.as_str()));

        // Deleting active account atomically promotes backup!
        let (_ok, repl) = vault.remove_account(&accs[0].id).unwrap();
        assert_eq!(repl.as_deref(), Some(b2.id.as_str()));

        // Custom provider CRUD + sanitized export contains ZERO keys.
        let cp = vault
            .upsert_custom_provider(CustomProviderDef {
                id: String::new(),
                name: "My vLLM".into(),
                protocol: "chat-completions".into(),
                base_url: "http://127.0.0.1:8000/v1".into(),
                auth_header_mode: "bearer".into(),
                extra_headers: BTreeMap::from([
                    ("X-App".into(), "test".into()),
                    ("Authorization".into(), "Bearer leak".into()),
                ]),
                extra_body: BTreeMap::from([(
                    "reasoning".into(),
                    serde_json::json!({ "effort": "none" }),
                )]),
                models: vec![CustomModelDef {
                    id: "qwen3-8b".into(),
                    name: Some("Qwen3 8B".into()),
                    model_type: "chat".into(),
                    context_limit: Some(32768),
                    output_limit: Some(4096),
                    input_cost_per_million: Some(0.0),
                    output_cost_per_million: Some(0.0),
                    temperature: Some(true),
                }],
                created_at: 0,
                updated_at: 0,
            })
            .unwrap();
        assert!(cp.id.starts_with("custom-my-vllm-"));
        assert_eq!(cp.extra_body["reasoning"]["effort"], "none");
        assert_eq!(VaultV2::open(&dir).get_custom_provider(&cp.id).unwrap().extra_body["reasoning"]["effort"], "none");
        let exp = serde_json::to_string(&vault.export_sanitized()).unwrap();
        assert!(!exp.contains("sk-backup-99999999"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_oauth_account_with_meta_stores_encrypted_headers_and_base_url() {
        let dir = std::env::temp_dir().join(format!("sv-vault-oauth-meta-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let vault = VaultV2::open(&dir);
        let token = OAuthTokenData {
            access: "sk-or-test-key".into(),
            refresh: String::new(),
            expires_at_ms: 0,
            rejected: false,
            account_label: None,
        };
        let headers = HashMap::from([
            (
                "HTTP-Referer".to_string(),
                "https://seavoice.app".to_string(),
            ),
            ("X-Title".to_string(), "SeaVoice".to_string()),
        ]);
        let acc = vault
            .save_oauth_account_with_meta(
                "openrouter",
                Some("OpenRouter PKCE"),
                &token,
                None,
                Some(&headers),
            )
            .unwrap();
        assert!(acc.active);
        assert_eq!(acc.auth_header_mode.as_deref(), Some("bearer"));
        assert_eq!(acc.extra_header_keys.len(), 2);
        let resolved = vault
            .get_active_credential("openrouter", &[], false)
            .unwrap();
        assert_eq!(resolved.api_key, "sk-or-test-key");
        assert_eq!(
            resolved
                .extra_headers
                .get("HTTP-Referer")
                .map(String::as_str),
            Some("https://seavoice.app")
        );
        assert_eq!(
            resolved.extra_headers.get("X-Title").map(String::as_str),
            Some("SeaVoice")
        );
        let raw = std::fs::read_to_string(dir.join("vault.v2.json")).unwrap();
        assert!(!raw.contains("sk-or-test-key"));
        assert!(!raw.contains("https://seavoice.app"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
