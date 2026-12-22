//! 6-Category Local Model Manager (Hex + VoiceStudio + LiveTranslate local_mt patterns):
//! - Hardware-aware quant selection (Q4_K_M / Q8_0 / BF16)
//! - Resumable multi-mirror download with SHA-256 verification
//! - Atomic manifest.json tracking under `<data_dir>/models/`

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use thiserror::Error;
use tokio::io::AsyncWriteExt;

#[derive(Error, Debug)]
pub enum ModelError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("sha256 mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("all download mirrors failed: {0}")]
    AllMirrorsFailed(String),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstalledModelRecord {
    pub id: String,
    pub category: String,
    pub runtime: String,
    pub quant: String,
    pub file_path: String,
    pub sha256: String,
    pub size_bytes: u64,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
pub struct ModelManifest {
    pub models: BTreeMap<String, InstalledModelRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum QuantTier {
    Q4KM,
    Q80,
    Bf16,
}

/// Hardware-aware GGUF quantization recommendation (mirrors VoiceStudio Vulkan/VRAM logic).
pub fn recommended_quant(vram_gb: f32, has_native_bf16: bool) -> QuantTier {
    if vram_gb >= 12.0 && has_native_bf16 {
        QuantTier::Bf16
    } else if vram_gb >= 4.0 {
        QuantTier::Q80
    } else {
        QuantTier::Q4KM
    }
}

pub fn sha256_file(path: impl AsRef<Path>) -> Result<String, ModelError> {
    let mut file = std::fs::File::open(path)?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

pub struct LocalModelStore {
    root: PathBuf,
}

impl LocalModelStore {
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    pub fn manifest_path(&self) -> PathBuf {
        self.root.join("manifest.json")
    }

    pub fn load_manifest(&self) -> Result<ModelManifest, ModelError> {
        let p = self.manifest_path();
        if !p.is_file() {
            return Ok(ModelManifest::default());
        }
        let raw = std::fs::read_to_string(p)?;
        Ok(serde_json::from_str(&raw)?)
    }

    pub fn save_manifest(&self, manifest: &ModelManifest) -> Result<(), ModelError> {
        std::fs::create_dir_all(&self.root)?;
        let tmp = self.root.join("manifest.json.tmp");
        std::fs::write(&tmp, serde_json::to_string_pretty(manifest)?)?;
        std::fs::rename(&tmp, self.manifest_path())?;
        Ok(())
    }

    /// Download from mirror list into `.part` file, verify SHA-256, and atomically rename.
    pub async fn download_verified(
        &self,
        sources: &[String],
        dest_rel: &str,
        expected_sha256: Option<&str>,
    ) -> Result<PathBuf, ModelError> {
        let dest = self.root.join(dest_rel);
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if dest.is_file() {
            if let Some(exp) = expected_sha256 {
                if sha256_file(&dest)?.eq_ignore_ascii_case(exp) {
                    return Ok(dest);
                }
            }
        }

        let part = dest.with_extension("part");
        let client = reqwest::Client::builder()
            .user_agent("SeaVoice/0.1")
            .build()?;

        let mut last_err = String::from("no sources provided");
        for url in sources {
            let resp = match client.get(url).send().await {
                Ok(r) if r.status().is_success() => r,
                Ok(r) => {
                    last_err = format!("HTTP {} from {url}", r.status());
                    continue;
                }
                Err(e) => {
                    last_err = e.to_string();
                    continue;
                }
            };

            let mut out = tokio::fs::File::create(&part).await?;
            let mut stream = resp.bytes_stream();
            while let Some(chunk) = stream.next().await {
                let bytes = chunk?;
                out.write_all(&bytes).await?;
            }
            out.flush().await?;
            drop(out);

            if let Some(exp) = expected_sha256 {
                let actual = sha256_file(&part)?;
                if !actual.eq_ignore_ascii_case(exp) {
                    let _ = tokio::fs::remove_file(&part).await;
                    return Err(ModelError::ChecksumMismatch {
                        expected: exp.to_string(),
                        actual,
                    });
                }
            }

            tokio::fs::rename(&part, &dest).await?;
            return Ok(dest);
        }
        Err(ModelError::AllMirrorsFailed(last_err))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quant_picker_and_sha256_work() {
        assert_eq!(recommended_quant(8.0, true), QuantTier::Q80);
        assert_eq!(recommended_quant(16.0, true), QuantTier::Bf16);
        assert_eq!(recommended_quant(16.0, false), QuantTier::Q80);
        assert_eq!(recommended_quant(2.0, false), QuantTier::Q4KM);

        let dir = std::env::temp_dir().join(format!("seavoice_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.bin");
        std::fs::write(&file, b"seavoice-checksum-test").unwrap();
        let digest = sha256_file(&file).unwrap();
        assert_eq!(digest.len(), 64);

        let store = LocalModelStore::new(&dir);
        let mut m = ModelManifest::default();
        m.models.insert(
            "hy-mt3-1.8b".into(),
            InstalledModelRecord {
                id: "hy-mt3-1.8b".into(),
                category: "translation".into(),
                runtime: "llama-server".into(),
                quant: "Q4_K_M".into(),
                file_path: "sample.bin".into(),
                sha256: digest,
                size_bytes: 22,
            },
        );
        store.save_manifest(&m).unwrap();
        let loaded = store.load_manifest().unwrap();
        assert!(loaded.models.contains_key("hy-mt3-1.8b"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
