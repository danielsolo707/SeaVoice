//! Read-only HuggingFace Hub / Hex cache scanner ("Found on this computer") and
//! custom local GGUF model importer (`custom-<16 hex>` with manifest & SHA-256 receipt),
//! mirroring Hex's `found_models.rs` and `custom_models.rs`.

use crate::catalog::{modified_ns, sha256_file_hex, CATALOG_MODELS};
use crate::gguf_header::{compression_label, read_gguf_header, GgufHeader, TensorTypes};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

const SUPPORTED_ARCHS: &[(&str, &str)] = &[
    ("parakeet", "Parakeet"),
    ("whisper", "Whisper"),
    ("qwen3_asr", "Qwen3-ASR"),
    ("cohere_asr", "Cohere Transcribe"),
    ("cohere_v2", "Cohere Transcribe 2"),
    ("sensevoice", "SenseVoice"),
    ("gigaam", "GigaAM"),
    ("granite_speech5_ctc", "Granite Speech"),
];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FoundModel {
    pub path: String,
    pub repository: String,
    pub revision: String,
    pub file_name: String,
    pub bytes: u64,
    pub catalog_id: Option<String>,
    pub name: String,
    pub architecture: String,
    pub variant: String,
    pub languages: Vec<String>,
    pub compression: String,
    pub tensor_bytes: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CustomModelManifest {
    pub id: String,
    pub name: String,
    pub architecture: String,
    pub variant: String,
    pub languages: Vec<String>,
    pub detects_language: bool,
    pub bytes: u64,
    pub sha256: String,
    pub source_file: String,
    pub local_path: String,
    pub imported_at: u64,
    pub k_quants: bool,
}

pub fn custom_models_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("custom")
}

fn hf_hub_dir() -> Option<PathBuf> {
    if let Ok(p) = std::env::var("HF_HUB_CACHE") {
        let pb = PathBuf::from(p);
        if pb.is_dir() {
            return Some(pb);
        }
    }
    if let Ok(p) = std::env::var("HF_HOME") {
        let pb = PathBuf::from(p).join("hub");
        if pb.is_dir() {
            return Some(pb);
        }
    }
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    let pb = PathBuf::from(home).join(".cache").join("huggingface").join("hub");
    pb.is_dir().then_some(pb)
}

fn validate_arch_and_profile(
    header: &GgufHeader,
    file_name: &str,
    types: TensorTypes,
) -> Result<(String, String, String, Vec<String>, bool), String> {
    let arch = header
        .string("general.architecture")
        .or_else(|| header.string("stt.architecture"))
        .unwrap_or("unknown")
        .to_lowercase();
    if !SUPPORTED_ARCHS.iter().any(|(a, _)| *a == arch) {
        return Err(format!("Unsupported speech architecture '{arch}'"));
    }
    let bad = header.unsupported_tensor_types(types);
    if !bad.is_empty() {
        return Err(format!("Unsupported tensor type(s): {}", bad.join(", ")));
    }
    let variant = header
        .string("general.model_variant")
        .or_else(|| header.string("stt.model_variant"))
        .or_else(|| header.string("general.basename"))
        .unwrap_or(&arch)
        .to_string();
    let name = header
        .string("general.name")
        .unwrap_or(file_name)
        .chars()
        .take(64)
        .collect::<String>();
    let langs = header
        .string_arrays
        .get("stt.languages")
        .cloned()
        .or_else(|| header.string_arrays.get("general.languages").cloned())
        .unwrap_or_else(|| vec!["*".to_string()]);
    let detects = header.bool("stt.capability.lang_detect")
        || matches!(arch.as_str(), "granite_speech5_ctc" | "whisper" | "qwen3_asr" | "cohere_v2");
    Ok((name, arch, variant, langs, detects))
}

/// Scans HuggingFace Hub cache (`~/.cache/huggingface/hub`) for compatible speech GGUF files (headers only).
pub fn scan_found_models() -> Vec<FoundModel> {
    let mut out = Vec::new();
    let Some(hub) = hf_hub_dir() else {
        return out;
    };
    let Ok(repos) = fs::read_dir(&hub) else {
        return out;
    };
    for repo in repos.flatten() {
        let folder = repo.file_name().to_string_lossy().into_owned();
        let Some(rest) = folder.strip_prefix("models--") else {
            continue;
        };
        let repo_name = rest.replacen("--", "/", 1);
        let snaps = repo.path().join("snapshots");
        let Ok(snap_entries) = fs::read_dir(&snaps) else {
            continue;
        };
        for snap in snap_entries.flatten() {
            let rev = snap.file_name().to_string_lossy().into_owned();
            let Ok(files) = fs::read_dir(snap.path()) else {
                continue;
            };
            for file in files.flatten() {
                let p = file.path();
                if p.extension().and_then(|e| e.to_str()) != Some("gguf") || !p.is_file() {
                    continue;
                }
                let Ok(meta) = fs::metadata(&p) else {
                    continue;
                };
                let fname = p
                    .file_name()
                    .and_then(|s| s.to_str())
                    .unwrap_or("")
                    .to_string();
                let catalog_id = CATALOG_MODELS
                    .iter()
                    .find(|m| m.artifact.repository == repo_name && m.artifact.filename == fname && m.artifact.bytes == meta.len())
                    .map(|m| m.id.to_string());
                let Ok(header) = read_gguf_header(&p) else {
                    continue;
                };
                let Ok((name, architecture, variant, languages, _)) =
                    validate_arch_and_profile(&header, &fname, TensorTypes::WITH_K_QUANTS)
                else {
                    continue;
                };
                out.push(FoundModel {
                    path: p.to_string_lossy().into_owned(),
                    repository: repo_name.clone(),
                    revision: rev.clone(),
                    file_name: fname,
                    bytes: meta.len(),
                    catalog_id,
                    name,
                    architecture,
                    variant,
                    languages,
                    compression: compression_label(&header).into(),
                    tensor_bytes: header.tensor_bytes,
                });
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

/// Imports a user-selected local `.gguf` file into `<data_dir>/models/custom/<sha256>.gguf`
/// after validating its GGUF header (never trusts arbitrary files!).
pub fn import_custom_model_file(data_dir: &Path, source_path: &Path) -> Result<CustomModelManifest, String> {
    if !source_path.is_file() {
        return Err(format!("Model file not found: {}", source_path.display()));
    }
    let fname = source_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("custom.gguf")
        .to_string();
    let header = read_gguf_header(source_path)?;
    let (name, arch, variant, langs, detects) =
        validate_arch_and_profile(&header, &fname, TensorTypes::WITH_K_QUANTS)?;
    let k_quants = header.uses_k_quants();
    let bytes = fs::metadata(source_path).map_err(|e| e.to_string())?.len();
    let sha256 = sha256_file_hex(source_path)?;
    let id = format!("custom-{}", &sha256[..16]);

    let dir = custom_models_dir(data_dir);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let dest = dir.join(format!("{sha256}.gguf"));
    if !dest.is_file() {
        let tmp = dir.join(format!("{sha256}.gguf.tmp"));
        fs::copy(source_path, &tmp).map_err(|e| e.to_string())?;
        fs::rename(&tmp, &dest).map_err(|e| e.to_string())?;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let manifest = CustomModelManifest {
        id: id.clone(),
        name,
        architecture: arch,
        variant,
        languages: langs,
        detects_language: detects,
        bytes,
        sha256,
        source_file: fname,
        local_path: dest.to_string_lossy().into_owned(),
        imported_at: now,
        k_quants,
    };
    let mpath = dir.join(format!("{id}.manifest.json"));
    let mtmp = mpath.with_extension("tmp");
    fs::write(&mtmp, serde_json::to_vec_pretty(&manifest).map_err(|e| e.to_string())?)
        .map_err(|e| e.to_string())?;
    fs::rename(&mtmp, &mpath).map_err(|e| e.to_string())?;
    let _ = modified_ns(&fs::metadata(&dest).map_err(|e| e.to_string())?);
    Ok(manifest)
}

pub fn list_custom_models(data_dir: &Path) -> Vec<CustomModelManifest> {
    let dir = custom_models_dir(data_dir);
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for ent in entries.flatten() {
        let p = ent.path();
        let name = p.file_name().and_then(|s| s.to_str()).unwrap_or("");
        if !name.ends_with(".manifest.json") {
            continue;
        }
        if let Ok(raw) = fs::read_to_string(&p) {
            if let Ok(m) = serde_json::from_str::<CustomModelManifest>(&raw) {
                if Path::new(&m.local_path).is_file() {
                    out.push(m);
                }
            }
        }
    }
    out.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out
}

pub fn find_custom_model(data_dir: &Path, id: &str) -> Option<CustomModelManifest> {
    list_custom_models(data_dir).into_iter().find(|m| m.id == id)
}

pub fn delete_custom_model(data_dir: &Path, id: &str) -> Result<u64, String> {
    let Some(m) = find_custom_model(data_dir, id) else {
        return Err(format!("Custom model '{id}' not found"));
    };
    let dir = custom_models_dir(data_dir);
    let _ = fs::remove_file(&m.local_path);
    let _ = fs::remove_file(dir.join(format!("{id}.manifest.json")));
    Ok(m.bytes)
}
