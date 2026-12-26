//! 6-Category Local Model Manager + Supervised Child-Process Runtime:
//! - Hardware-aware quant selection (Q4_K_M / Q8_0 / BF16)
//! - Resumable multi-mirror HTTP download with live progress events, cancellation, and SHA-256 check
//! - Atomic manifest.json persistence under `<data_dir>/models/`
//! - ManagedProcess supervisor with Windows Kill-On-Close Job Objects so child servers never orphan

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::io::{BufRead, BufReader, Read};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex as StdMutex, OnceLock,
};
use thiserror::Error;
use tokio::io::AsyncWriteExt;
use tokio::sync::broadcast;

#[derive(Error, Debug)]
pub enum ModelError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("http error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("download cancelled")]
    Cancelled,
    #[error("sha256 mismatch: expected {expected}, got {actual}")]
    ChecksumMismatch { expected: String, actual: String },
    #[error("all download mirrors failed: {0}")]
    AllMirrorsFailed(String),
    #[error("server error: {0}")]
    Server(String),
}


/// Max time to wait for the next chunk before treating the stream as hung.
pub const READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// True when accepting `chunk_len` more bytes would exceed the byte cap.
pub fn chunk_exceeds_cap(done: u64, chunk_len: u64, cap: u64) -> bool {
    done > cap || chunk_len > cap - done
}

/// Process-wide per-destination download locks: concurrent downloads of the
/// same model serialize instead of racing on one `.part` file.
pub fn download_lock_for(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogModelEntry {
    pub id: String,
    pub name: String,
    pub category: String,
    pub runtime: String,
    pub quant: String,
    pub filename: String,
    pub size_bytes: u64,
    pub sha256: Option<String>,
    pub sources: Vec<String>,
}

pub fn builtin_downloadable_catalog() -> Vec<CatalogModelEntry> {
    vec![
        CatalogModelEntry {
            id: "hy-mt3-1.8b".into(),
            name: "Hy-MT3 1.8B (Fast Local MT)".into(),
            category: "translation".into(),
            runtime: "llama-server".into(),
            quant: "Q4_K_M".into(),
            filename: "gguf/hy-mt3-1.8b/Hy-MT3-1.8B-Q4_K_M.gguf".into(),
            size_bytes: 1_348_432_160,
            sha256: Some("bae6e591103654ff43ef0de7d1492f6e6df1f955505f6bb2cc52e86fc399a942".into()),
            sources: vec![
                "https://hf-mirror.com/tencent/Hy-MT3-1.8B-GGUF/resolve/main/Hy-MT3-1.8B-Q4_K_M.gguf".into(),
                "https://huggingface.co/tencent/Hy-MT3-1.8B-GGUF/resolve/main/Hy-MT3-1.8B-Q4_K_M.gguf".into(),
            ],
        },
        CatalogModelEntry {
            id: "hy-mt3-7b".into(),
            name: "Hy-MT3 7B (High-Quality Local MT)".into(),
            category: "translation".into(),
            runtime: "llama-server".into(),
            quant: "Q4_K_M".into(),
            filename: "gguf/hy-mt3-7b/Hy-MT3-7B-Q4_K_M.gguf".into(),
            size_bytes: 5_145_531_232,
            sha256: Some("e08a5098918c6615e1a84fbe714637237bfdc832e17761bdde4bb65878eb17c9".into()),
            sources: vec![
                "https://hf-mirror.com/tencent/Hy-MT3-7B-GGUF/resolve/main/Hy-MT3-7B-Q4_K_M.gguf".into(),
                "https://huggingface.co/tencent/Hy-MT3-7B-GGUF/resolve/main/Hy-MT3-7B-Q4_K_M.gguf".into(),
            ],
        },
        CatalogModelEntry {
            id: "galtransl-v4-4b".into(),
            name: "GalTransl v4 4B (Anime / VN / Games)".into(),
            category: "translation".into(),
            runtime: "llama-server".into(),
            quant: "Q5_K_S".into(),
            filename: "gguf/galtransl-v4-4b/Galtransl-v4-4B-2601-Q5_K_S.gguf".into(),
            size_bytes: 2_823_707_232,
            sha256: Some("2458cd336abc86d91f37df1a4375d59b96d32012fe6382c8265e640e84cea204".into()),
            sources: vec![
                "https://hf-mirror.com/SakuraLLM/GalTransl-v4-4B-2601/resolve/main/Galtransl-v4-4B-2601-Q5_K_S.gguf".into(),
                "https://huggingface.co/SakuraLLM/GalTransl-v4-4B-2601/resolve/main/Galtransl-v4-4B-2601-Q5_K_S.gguf".into(),
            ],
        },
        CatalogModelEntry {
            id: "whisper-large-v3-turbo".into(),
            name: "Whisper large-v3-turbo (GGML Q8_0)".into(),
            category: "asr".into(),
            runtime: "transcribe-cpp".into(),
            quant: "Q8_0".into(),
            filename: "asr/whisper-large-v3-turbo/ggml-large-v3-turbo-q8_0.bin".into(),
            size_bytes: 874_000_000,
            sha256: None,
            sources: vec![
                "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin".into(),
                "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin".into(),
            ],
        },
        CatalogModelEntry {
            id: "omnivoice-gguf".into(),
            name: "OmniVoice GGUF Q8_0 (600+ langs Clone)".into(),
            category: "tts".into(),
            runtime: "omnivoice-gguf".into(),
            quant: "Q8_0".into(),
            filename: "tts/omnivoice-gguf/omnivoice-base-Q8_0.gguf".into(),
            size_bytes: 990_000_000,
            sha256: None,
            sources: vec![
                "https://hf-mirror.com/Serveurperso/OmniVoice-GGUF/resolve/main/omnivoice-base-Q8_0.gguf".into(),
                "https://huggingface.co/Serveurperso/OmniVoice-GGUF/resolve/main/omnivoice-base-Q8_0.gguf".into(),
            ],
        },
        CatalogModelEntry {
            id: "htdemucs".into(),
            name: "HTDemucs (Vocal / Music Separation)".into(),
            category: "separation".into(),
            runtime: "cloud-gpu".into(),
            quant: "FP16".into(),
            filename: "separation/htdemucs/955717e8-8726e21a.th".into(),
            size_bytes: 335_000_000,
            sha256: None,
            sources: vec![
                "https://dl.fbaipublicfiles.com/demucs/hybrid_transformer/955717e8-8726e21a.th".into(),
            ],
        },
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadProgress {
    pub model_id: String,
    pub stage: String, // "downloading" | "verifying" | "installed" | "cancelled" | "error"
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub percent: f32,
    pub message: String,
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

    pub fn root(&self) -> &Path {
        &self.root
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

    pub fn record_installed(&self, rec: InstalledModelRecord) -> Result<(), ModelError> {
        let mut m = self.load_manifest()?;
        m.models.insert(rec.id.clone(), rec);
        self.save_manifest(&m)
    }

    pub fn remove_installed_record(&self, id: &str) -> Result<Option<InstalledModelRecord>, ModelError> {
        let mut m = self.load_manifest()?;
        let removed = m.models.remove(id);
        if removed.is_some() {
            self.save_manifest(&m)?;
        }
        Ok(removed)
    }

    /// Delete an installed local model (both its disk file / `.part` file and its `manifest.json` entry).
    /// Returns bytes freed.
    pub fn delete_installed_model(&self, id: &str) -> Result<u64, ModelError> {
        let mut m = self.load_manifest()?;
        let mut freed = 0u64;
        if let Some(rec) = m.models.remove(id) {
            let p = PathBuf::from(&rec.file_path);
            let resolved = if p.is_absolute() {
                p
            } else {
                self.root.join(&p)
            };
            if resolved.is_file() {
                freed += std::fs::metadata(&resolved).map(|md| md.len()).unwrap_or(0);
                let _ = std::fs::remove_file(&resolved);
            }
            let part = resolved.with_extension("part");
            if part.is_file() {
                freed += std::fs::metadata(&part).map(|md| md.len()).unwrap_or(0);
                let _ = std::fs::remove_file(&part);
            }
            if let Some(parent) = resolved.parent() {
                if parent != self.root
                    && parent.starts_with(&self.root)
                    && std::fs::read_dir(parent)
                        .map(|mut d| d.next().is_none())
                        .unwrap_or(false)
                {
                    let _ = std::fs::remove_dir(parent);
                }
            }
            self.save_manifest(&m)?;
            return Ok(freed);
        }
        // Also clean catalog `.part` file if download was only partial.
        if let Some(spec) = builtin_downloadable_catalog().into_iter().find(|c| c.id == id) {
            let dest = self.root.join(&spec.filename);
            for cand in [dest.clone(), dest.with_extension("part")] {
                if cand.is_file() {
                    freed += std::fs::metadata(&cand).map(|md| md.len()).unwrap_or(0);
                    let _ = std::fs::remove_file(&cand);
                }
            }
        }
        Ok(freed)
    }

    /// Clean all `.part` / `.partial` files inside `<data_dir>/models/` (recursively up to depth 3).
    /// Returns `(files_removed, bytes_freed)`.
    pub fn clean_partial_files(&self) -> (usize, u64) {
        fn walk(dir: &Path, depth: usize, count: &mut usize, bytes: &mut u64) {
            if depth == 0 {
                return;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    walk(&p, depth - 1, count, bytes);
                } else if p.is_file() {
                    let ext = p
                        .extension()
                        .and_then(|e| e.to_str())
                        .unwrap_or("")
                        .to_ascii_lowercase();
                    if ext == "part" || ext == "partial" {
                        let sz = std::fs::metadata(&p).map(|m| m.len()).unwrap_or(0);
                        if std::fs::remove_file(&p).is_ok() {
                            *count += 1;
                            *bytes += sz;
                        }
                    }
                }
            }
        }
        let mut count = 0usize;
        let mut bytes = 0u64;
        walk(&self.root, 4, &mut count, &mut bytes);
        (count, bytes)
    }

    /// Scan `<models_root>/manifest.json` + `<models_root>/gguf/**/*.gguf` for installed local LLM GGUF models
    /// (excluding ASR/VAD GGUFs whose filenames match `silero-vad` or `known_asr_filenames`).
    pub fn list_local_llm_models(&self, known_asr_filenames: &[&str]) -> Vec<InstalledModelRecord> {
        let mut by_path: HashMap<String, InstalledModelRecord> = HashMap::new();
        let manifest = self.load_manifest().unwrap_or_default();
        for rec in manifest.models.into_values() {
            if rec.category != "translation" && rec.runtime != "llama-server" {
                continue;
            }
            let p = PathBuf::from(&rec.file_path);
            let resolved = if p.is_absolute() {
                p
            } else {
                self.root.join(&p)
            };
            if resolved.is_file() {
                let norm = resolved.to_string_lossy().to_ascii_lowercase();
                let mut fixed = rec;
                fixed.file_path = resolved.to_string_lossy().into_owned();
                if let Ok(md) = std::fs::metadata(&resolved) {
                    fixed.size_bytes = md.len();
                }
                by_path.insert(norm, fixed);
            }
        }

        // Also scan `<models_root>/gguf/` (up to depth 2) for manually placed or unregistered LLM GGUFs.
        let gguf_root = self.root.join("gguf");
        fn collect_ggufs(dir: &Path, depth: usize, out: &mut Vec<PathBuf>) {
            if depth == 0 {
                return;
            }
            let Ok(entries) = std::fs::read_dir(dir) else {
                return;
            };
            for ent in entries.flatten() {
                let p = ent.path();
                if p.is_dir() {
                    collect_ggufs(&p, depth - 1, out);
                } else if p.is_file()
                    && p.extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
                {
                    out.push(p);
                }
            }
        }
        let mut disk_files = Vec::new();
        collect_ggufs(&gguf_root, 3, &mut disk_files);

        for path in disk_files {
            let fname = path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .to_string();
            let low = fname.to_ascii_lowercase();
            if low.starts_with("silero-vad")
                || known_asr_filenames
                    .iter()
                    .any(|asr| asr.eq_ignore_ascii_case(&fname))
                || low.contains("whisper")
                || low.contains("parakeet")
                || low.contains("transcribe")
                || low.contains("qwen3-asr")
                || low.contains("moonshine")
                || low.contains("sensevoice")
                || low.contains("voxtral")
            {
                continue;
            }
            let norm = path.to_string_lossy().to_ascii_lowercase();
            if by_path.contains_key(&norm) {
                continue;
            }
            // Verify valid GGUF magic header so partial/corrupted files aren't listed as ready.
            if !has_gguf_magic(&path) {
                continue;
            }
            let stem = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("local-gguf")
                .to_string();
            let id = stem
                .to_ascii_lowercase()
                .chars()
                .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '.' || c == '_' { c } else { '-' })
                .collect::<String>();
            let quant = infer_quant_from_filename(&fname).unwrap_or_else(|| "GGUF".into());
            let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            by_path.insert(
                norm,
                InstalledModelRecord {
                    id,
                    category: "translation".into(),
                    runtime: "llama-server".into(),
                    quant,
                    file_path: path.to_string_lossy().into_owned(),
                    sha256: String::new(),
                    size_bytes,
                },
            );
        }

        let mut list: Vec<InstalledModelRecord> = by_path.into_values().collect();
        list.sort_by(|a, b| a.id.cmp(&b.id));
        list
    }

    /// Download with live progress broadcasting, HTTP Range resume support, cancellation, and SHA-256 verification.
    pub async fn download_verified(
        &self,
        model_id: &str,
        sources: &[String],
        dest_rel: &str,
        expected_sha256: Option<&str>,
        expected_size: Option<u64>,
        progress_tx: Option<&broadcast::Sender<DownloadProgress>>,
        cancel: Option<&Arc<AtomicBool>>,
    ) -> Result<(PathBuf, String, u64), ModelError> {
        let emit = |stage: &str, done: u64, total: u64, msg: &str| {
            if let Some(tx) = progress_tx {
                let pct = if total > 0 {
                    (done as f32 / total as f32 * 100.0).clamp(0.0, 100.0)
                } else {
                    0.0
                };
                let _ = tx.send(DownloadProgress {
                    model_id: model_id.to_string(),
                    stage: stage.to_string(),
                    bytes_done: done,
                    bytes_total: total,
                    percent: pct,
                    message: msg.to_string(),
                });
            }
        };

        let dest = self.root.join(dest_rel);
        let _download_guard = download_lock_for(&dest.to_string_lossy()).lock_owned().await;
        if let Some(parent) = dest.parent() {
            tokio::fs::create_dir_all(parent).await?;
        }
        if dest.is_file() {
            let size = std::fs::metadata(&dest)?.len();
            let digest = sha256_file(&dest)?;
            if expected_sha256.is_none() || expected_sha256.unwrap().eq_ignore_ascii_case(&digest) {
                emit("installed", size, size, "Already installed and verified");
                return Ok((dest, digest, size));
            }
        }

        let part = dest.with_extension("part");
        let client = reqwest::Client::builder()
            .user_agent("SeaVoice/0.1")
            .connect_timeout(std::time::Duration::from_secs(15))
            .build()?;

        let mut last_err = String::from("no sources provided");
        for url in sources {
            if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
                emit("cancelled", 0, 0, "Cancelled");
                return Err(ModelError::Cancelled);
            }

            let existing = if part.is_file() {
                std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0)
            } else {
                0
            };

            let mut req = client.get(url);
            if existing > 0 {
                req = req.header("Range", format!("bytes={existing}-"));
            }

            let resp = match req.send().await {
                Ok(r) if r.status().is_success() || r.status() == reqwest::StatusCode::PARTIAL_CONTENT => r,
                Ok(r) => {
                    last_err = format!("HTTP {} from {url}", r.status());
                    continue;
                }
                Err(e) => {
                    last_err = e.to_string();
                    continue;
                }
            };

            let resumed = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT && existing > 0;
            let content_len = resp.content_length().unwrap_or(0);
            let total_bytes = if resumed { existing + content_len } else { content_len };
            // Byte cap enforced while streaming: pinned size when known,
            // otherwise the server's own declared length.
            let byte_cap = expected_size.filter(|n| *n > 0).or(if total_bytes > 0 {
                Some(total_bytes)
            } else {
                None
            });
            let mut done_bytes = if resumed { existing } else { 0 };

            let mut out = if resumed {
                tokio::fs::OpenOptions::new().append(true).open(&part).await?
            } else {
                tokio::fs::File::create(&part).await?
            };

            let mut last_emit = std::time::Instant::now();
            let mut speed_sample_at = std::time::Instant::now();
            let mut speed_sample_bytes = done_bytes;
            let mut smoothed_mbps = 0.0f64;
            emit("downloading", done_bytes, total_bytes, &format!("Downloading from {url}"));

            let mut stream = resp.bytes_stream();
            let mut stream_err: Option<String> = None;
            let mut oversize = false;
            loop {
                let chunk = match tokio::time::timeout(READ_TIMEOUT, stream.next()).await {
                    Ok(Some(c)) => c,
                    Ok(None) => break,
                    Err(_) => {
                        stream_err = Some(format!(
                            "Stream stalled: no data for {}s from {url}",
                            READ_TIMEOUT.as_secs()
                        ));
                        break;
                    }
                };
                if cancel.map(|c| c.load(Ordering::Relaxed)).unwrap_or(false) {
                    drop(out);
                    emit("cancelled", done_bytes, total_bytes, "Download cancelled by user");
                    return Err(ModelError::Cancelled);
                }
                let bytes = match chunk {
                    Ok(b) => b,
                    Err(e) => {
                        stream_err = Some(e.to_string());
                        break;
                    }
                };
                if let Some(cap) = byte_cap {
                    if chunk_exceeds_cap(done_bytes, bytes.len() as u64, cap) {
                        stream_err = Some(format!(
                            "Oversize stream from {url}: exceeds cap of {cap} bytes"
                        ));
                        oversize = true;
                        break;
                    }
                }
                out.write_all(&bytes).await?;
                done_bytes += bytes.len() as u64;
                if last_emit.elapsed() >= std::time::Duration::from_millis(160) {
                    let dt = speed_sample_at.elapsed().as_secs_f64();
                    if dt >= 0.4 {
                        let inst_mbps = (done_bytes.saturating_sub(speed_sample_bytes) as f64)
                            / (1024.0 * 1024.0)
                            / dt;
                        smoothed_mbps = if smoothed_mbps <= 0.0 {
                            inst_mbps
                        } else {
                            0.65 * smoothed_mbps + 0.35 * inst_mbps
                        };
                        speed_sample_at = std::time::Instant::now();
                        speed_sample_bytes = done_bytes;
                    }
                    let msg = if smoothed_mbps > 0.05 {
                        format!("Downloading · {smoothed_mbps:.1} MB/s")
                    } else {
                        "Downloading...".to_string()
                    };
                    emit("downloading", done_bytes, total_bytes, &msg);
                    last_emit = std::time::Instant::now();
                }
            }
            out.flush().await?;
            drop(out);
            if oversize {
                // Poisoned partial must not keep growing via resume.
                let _ = tokio::fs::remove_file(&part).await;
            }
            if let Some(e) = stream_err {
                last_err = e;
                continue;
            }

            if expected_sha256.is_none()
                && dest
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("gguf"))
                && !has_gguf_magic(&part)
            {
                let _ = tokio::fs::remove_file(&part).await;
                last_err = format!("Downloaded file from {url} is not a valid GGUF binary");
                continue;
            }

            emit("verifying", done_bytes, total_bytes.max(done_bytes), "Verifying SHA-256...");
            let actual = sha256_file(&part)?;
            if let Some(exp) = expected_sha256 {
                if !actual.eq_ignore_ascii_case(exp) {
                    let _ = tokio::fs::remove_file(&part).await;
                    emit("error", done_bytes, total_bytes, "SHA-256 mismatch");
                    return Err(ModelError::ChecksumMismatch {
                        expected: exp.to_string(),
                        actual,
                    });
                }
            }

            tokio::fs::rename(&part, &dest).await?;
            let final_size = std::fs::metadata(&dest)?.len();
            emit("installed", final_size, final_size, "Installed & verified");
            return Ok((dest, actual, final_size));
        }

        emit("error", 0, 0, &last_err);
        Err(ModelError::AllMirrorsFailed(last_err))
    }
}

// ── Supervised Local Server Process (Win32 Kill-on-Close Job Object) ──

pub fn free_localhost_port() -> Result<u16, ModelError> {
    let listener = TcpListener::bind("127.0.0.1:0")?;
    Ok(listener.local_addr()?.port())
}

#[cfg(windows)]
fn assign_kill_on_close_job(pid: u32) {
    use std::sync::OnceLock;
    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
        SetInformationJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    };
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

    static JOB: OnceLock<usize> = OnceLock::new();
    let job_addr = *JOB.get_or_init(|| unsafe {
        let j = CreateJobObjectW(std::ptr::null(), std::ptr::null());
        if !j.is_null() {
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            SetInformationJobObject(
                j,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const _,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            );
        }
        j as usize
    });
    if job_addr == 0 {
        return;
    }
    unsafe {
        let hproc = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
        if !hproc.is_null() {
            AssignProcessToJobObject(job_addr as HANDLE, hproc);
            CloseHandle(hproc);
        }
    }
}

/// Verify that a file begins with the 4-byte `GGUF` magic header.
pub fn has_gguf_magic(path: &Path) -> bool {
    let Ok(mut f) = std::fs::File::open(path) else {
        return false;
    };
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic).is_ok() && &magic == b"GGUF"
}

/// Infer quantization label (e.g. `Q4_K_M`, `Q8_0`, `BF16`) from a GGUF filename.
pub fn infer_quant_from_filename(filename: &str) -> Option<String> {
    let upper = filename.to_ascii_uppercase();
    for tag in [
        "Q2_K", "Q3_K_S", "Q3_K_M", "Q3_K_L", "Q4_0", "Q4_1", "Q4_K_S", "Q4_K_M", "Q5_0",
        "Q5_1", "Q5_K_S", "Q5_K_M", "Q6_K", "Q8_0", "IQ3_XXS", "IQ3_XS", "IQ4_XS", "IQ4_NL",
        "F16", "FP16", "BF16", "F32",
    ] {
        if upper.contains(tag) {
            return Some(tag.to_string());
        }
    }
    None
}

/// Resolve SeaVoice's bundled `runtime/` directory (next to `SeaVoice.exe` in Release builds).
/// Search order:
/// 1. Explicit `SEAVOICE_RUNTIME_DIR` environment override
/// 2. `<exe_dir>/runtime` (official portable Release layout)
/// 3. In debug/workspace builds: `<workspace>/build-cache/runtime` near the binary or cwd
pub fn resolve_bundled_runtime_root() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("SEAVOICE_RUNTIME_DIR") {
        let p = PathBuf::from(env_dir.trim());
        if p.is_dir() {
            return Some(p);
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(exe_dir) = exe.parent() {
            let bundled = exe_dir.join("runtime");
            if bundled.is_dir() {
                return Some(bundled);
            }
            let mut cur = Some(exe_dir);
            // Walk up to 8 ancestors so cargo test binaries (`target/debug/build/<crate>/<hash>/out/*.exe`)
            // also locate `<workspace>/build-cache/runtime` automatically.
            for _ in 0..8 {
                let Some(dir) = cur else { break };
                let dev = dir.join("build-cache").join("runtime");
                if dev.is_dir() && (cfg!(debug_assertions) || dir.join("Cargo.toml").is_file()) {
                    return Some(dev);
                }
                cur = dir.parent();
            }
        }
    }
    if let Ok(cwd) = std::env::current_dir() {
        let mut cur = Some(cwd.as_path());
        for _ in 0..4 {
            let Some(dir) = cur else { break };
            let dev = dir.join("build-cache").join("runtime");
            if dev.is_dir() && (cfg!(debug_assertions) || dir.join("Cargo.toml").is_file()) {
                return Some(dev);
            }
            cur = dir.parent();
        }
    }
    None
}

/// Resolve a relative file inside the bundled `runtime/` directory.
pub fn resolve_bundled_file(rel_path: &str) -> Option<PathBuf> {
    let root = resolve_bundled_runtime_root()?;
    let candidate = root.join(rel_path);
    candidate.is_file().then_some(candidate)
}

pub struct ManagedProcess {
    pub name: String,
    pub port: u16,
    child: Option<Child>,
    stderr_tail: Arc<StdMutex<VecDeque<String>>>,
}

impl ManagedProcess {
    pub fn spawn(name: impl Into<String>, exe: &Path, args: &[String], port: u16) -> Result<Self, ModelError> {
        Self::spawn_with_env(name, exe, args, &[], None, port)
    }

    pub fn spawn_with_env(
        name: impl Into<String>,
        exe: &Path,
        args: &[String],
        envs: &[(String, String)],
        cwd: Option<&Path>,
        port: u16,
    ) -> Result<Self, ModelError> {
        let mut cmd = Command::new(exe);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
        }
        for (k, v) in envs {
            cmd.env(k, v);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let mut child = cmd.spawn()?;
        #[cfg(windows)]
        assign_kill_on_close_job(child.id());

        let stderr_tail = Arc::new(StdMutex::new(VecDeque::with_capacity(40)));
        if let Some(err_pipe) = child.stderr.take() {
            let tail_bg = stderr_tail.clone();
            let _ = std::thread::Builder::new()
                .name("seavoice-proc-stderr".into())
                .spawn(move || {
                    let reader = BufReader::new(err_pipe);
                    for line in reader.lines().map_while(Result::ok) {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let mut g = tail_bg.lock().unwrap_or_else(|e| e.into_inner());
                        if g.len() >= 40 {
                            g.pop_front();
                        }
                        g.push_back(trimmed.chars().take(240).collect());
                    }
                });
        }
        Ok(Self {
            name: name.into(),
            port,
            child: Some(child),
            stderr_tail,
        })
    }

    pub fn recent_stderr(&self) -> String {
        let g = self.stderr_tail.lock().unwrap_or_else(|e| e.into_inner());
        g.iter().cloned().collect::<Vec<_>>().join(" | ")
    }

    pub fn pid(&self) -> Option<u32> {
        self.child.as_ref().map(|c| c.id())
    }

    pub fn is_running(&mut self) -> bool {
        match self.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }

    pub fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for ManagedProcess {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quant_picker_catalog_and_sha256_work() {
        assert_eq!(recommended_quant(8.0, true), QuantTier::Q80);
        assert_eq!(recommended_quant(16.0, true), QuantTier::Bf16);
        assert_eq!(recommended_quant(16.0, false), QuantTier::Q80);
        assert_eq!(recommended_quant(2.0, false), QuantTier::Q4KM);
        assert!(builtin_downloadable_catalog().len() >= 6);
        assert!(free_localhost_port().unwrap() > 0);

        let dir = std::env::temp_dir().join(format!("seavoice_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.bin");
        std::fs::write(&file, b"seavoice-checksum-test").unwrap();
        let digest = sha256_file(&file).unwrap();
        assert_eq!(digest.len(), 64);

        let store = LocalModelStore::new(&dir);
        store
            .record_installed(InstalledModelRecord {
                id: "hy-mt3-1.8b".into(),
                category: "translation".into(),
                runtime: "llama-server".into(),
                quant: "Q4_K_M".into(),
                file_path: "sample.bin".into(),
                sha256: digest,
                size_bytes: 22,
            })
            .unwrap();
        let loaded = store.load_manifest().unwrap();
        assert!(loaded.models.contains_key("hy-mt3-1.8b"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn cap_and_per_model_lock() {
        assert!(!chunk_exceeds_cap(0, 100, 100));
        assert!(chunk_exceeds_cap(100, 1, 100));
        assert!(chunk_exceeds_cap(u64::MAX - 1, 10, u64::MAX));
        let a1 = download_lock_for("models/a.gguf");
        let a2 = download_lock_for("models/a.gguf");
        let b = download_lock_for("models/b.gguf");
        assert!(Arc::ptr_eq(&a1, &a2));
        assert!(!Arc::ptr_eq(&a1, &b));
    }

    #[tokio::test]
    async fn per_model_lock_serializes() {
        let lock = download_lock_for("models/serialize.gguf");
        let guard = lock.clone().lock_owned().await;
        assert!(lock.clone().try_lock_owned().is_err());
        drop(guard);
        assert!(lock.try_lock_owned().is_ok());
    }
}
