//! 6-Category Local Model Manager + Supervised Child-Process Runtime:
//! - Hardware-aware quant selection (Q4_K_M / Q8_0 / BF16)
//! - Resumable multi-mirror HTTP download with live progress events, cancellation, and SHA-256 check
//! - Atomic manifest.json persistence under `<data_dir>/models/`
//! - ManagedProcess supervisor with Windows Kill-On-Close Job Objects so child servers never orphan

use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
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
                if last_emit.elapsed() >= std::time::Duration::from_millis(120) {
                    emit("downloading", done_bytes, total_bytes, "Downloading...");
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

/// Resolve SeaVoice's bundled `runtime/` directory (next to `SeaVoice.exe` in Release builds).
/// Search order:
/// 1. Explicit `SEAVOICE_RUNTIME_DIR` environment override
/// 2. `<exe_dir>/runtime` (official portable Release layout)
/// 3. In debug builds only: `<workspace>/build-cache/runtime` near the binary or cwd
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
            #[cfg(debug_assertions)]
            {
                let mut cur = Some(exe_dir);
                for _ in 0..4 {
                    let Some(dir) = cur else { break };
                    let dev = dir.join("build-cache").join("runtime");
                    if dev.is_dir() {
                        return Some(dev);
                    }
                    cur = dir.parent();
                }
            }
        }
    }
    #[cfg(debug_assertions)]
    {
        if let Ok(cwd) = std::env::current_dir() {
            let dev = cwd.join("build-cache").join("runtime");
            if dev.is_dir() {
                return Some(dev);
            }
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
            .stderr(Stdio::null());
        for (k, v) in envs {
            cmd.env(k, v);
        }
        if let Some(dir) = cwd {
            cmd.current_dir(dir);
        }
        let child = cmd.spawn()?;
        #[cfg(windows)]
        assign_kill_on_close_job(child.id());
        Ok(Self {
            name: name.into(),
            port,
            child: Some(child),
        })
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
