//! Persistent atomic settings.json (`pipeline_cfg` + `worker_cfg` + overlay prefs).
//! The Dictate / Dubbing / Meetings / OCR feature engines that used to live
//! here were removed in the v0.2.0 live-only focus cut.

use base64::Engine;
use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::pipeline::PipelineConfig;
use crate::worker_supervisor::WorkerRuntimeConfig;
use crate::{DaemonState, OverlayPrefs};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedSettings {
    pub pipeline: PipelineConfig,
    pub worker: WorkerRuntimeConfig,
    #[serde(default)]
    pub overlay: OverlayPrefs,
}

const TOKEN_PREFIX: &str = "dpapi:";

/// Encrypt the worker auth token for settings.json with the same DPAPI
/// mechanism that protects provider keys. Empty stays empty.
pub fn protect_token(plain: &str) -> String {
    if plain.is_empty() || plain.starts_with(TOKEN_PREFIX) {
        return plain.to_string();
    }
    match engine_native_win::dpapi_protect(plain.as_bytes()) {
        Ok(cipher) => format!(
            "{TOKEN_PREFIX}{}",
            base64::engine::general_purpose::STANDARD.encode(cipher)
        ),
        // Never fall back to plaintext silently on Windows; empty token
        // forces re-entry instead of leaking the secret at rest.
        Err(_) => String::new(),
    }
}

/// Decrypt a stored token. Legacy plaintext values (pre-fix settings.json)
/// are accepted once and re-encrypted on the next save (migration).
pub fn unprotect_token(stored: &str) -> String {
    let Some(b64) = stored.strip_prefix(TOKEN_PREFIX) else {
        return stored.to_string();
    };
    let Ok(cipher) = base64::engine::general_purpose::STANDARD.decode(b64) else {
        return String::new();
    };
    match engine_native_win::dpapi_unprotect(&cipher) {
        Ok(plain) => String::from_utf8_lossy(&plain).into_owned(),
        Err(_) => String::new(),
    }
}

pub fn load_persisted_settings(data_dir: &Path) -> Option<PersistedSettings> {
    let p = data_dir.join("settings.json");
    let raw = std::fs::read_to_string(p).ok()?;
    let mut settings: PersistedSettings = serde_json::from_str(&raw).ok()?;
    settings.worker.auth_token = unprotect_token(&settings.worker.auth_token);
    Some(settings)
}

pub fn save_persisted_settings(state: &DaemonState) {
    let mut worker = state.worker_cfg.lock().clone();
    worker.auth_token = protect_token(&worker.auth_token);
    let settings = PersistedSettings {
        pipeline: state.pipeline_cfg.lock().clone(),
        worker,
        overlay: state.overlay_prefs.lock().clone(),
    };
    let p = state.data_dir.join("settings.json");
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = p.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_string_pretty(&settings) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_roundtrips_and_is_not_plaintext_at_rest() {
        let stored = protect_token("secret-token-123");
        assert!(stored.starts_with(TOKEN_PREFIX));
        assert!(!stored.contains("secret-token-123"));
        assert_eq!(unprotect_token(&stored), "secret-token-123");
    }

    #[test]
    fn legacy_plaintext_token_migrates() {
        assert_eq!(unprotect_token("old-plain"), "old-plain");
        assert_eq!(protect_token(""), "");
        assert_eq!(unprotect_token("dpapi:not-base64!!"), "");
    }
}
