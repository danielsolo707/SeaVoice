//! Hex-style single-file pinned GGUF downloader:
//! - Exact pinned HF URL (`https://huggingface.co/{repo}/resolve/{rev}/{filename}`)
//! - Supports `HF_ENDPOINT` override + automatic fallback to `https://hf-mirror.com`
//! - Resumable `.gguf.partial` with HTTP Range header
//! - Full SHA-256 verification before atomic rename & `.gguf.verified.json` receipt
//! - Instant cancellation via `AtomicBool` (partial progress preserved for resume!)

use crate::catalog::{
    find_catalog_model, models_root, receipt_matches, sha256_file_hex, write_artifact_receipt,
    GgufArtifactRef, SILERO_VAD_ARTIFACT,
};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex as StdMutex, OnceLock};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::AsyncWriteExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DownloadStage {
    Downloading,
    Verifying,
    Installed,
    Cancelled,
    Error,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadEvent {
    pub model_id: String,
    pub stage: DownloadStage,
    pub bytes_done: u64,
    pub bytes_total: u64,
    pub percent: f32,
    pub message: String,
}


/// Max time to wait for the next chunk before treating the stream as hung.
pub const READ_TIMEOUT: Duration = Duration::from_secs(30);

/// True when accepting `chunk_len` more bytes would exceed the pinned size.
pub fn chunk_exceeds_cap(done: u64, chunk_len: u64, cap: u64) -> bool {
    done > cap || chunk_len > cap - done
}

/// Process-wide per-artifact download locks: two concurrent downloads of the
/// same model serialize instead of racing on one `.partial` file. The second
/// caller waits, then sees the verified install and returns immediately.
fn download_lock_for(key: &str) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<StdMutex<HashMap<String, Arc<tokio::sync::Mutex<()>>>>> = OnceLock::new();
    let map = LOCKS.get_or_init(|| StdMutex::new(HashMap::new()));
    let mut guard = map.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(key.to_string())
        .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
        .clone()
}

fn mirror_endpoints() -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(env_ep) = std::env::var("HF_ENDPOINT") {
        let trimmed = env_ep.trim().trim_end_matches('/').to_string();
        if trimmed.starts_with("https://") {
            out.push(trimmed);
        }
    }
    for d in ["https://huggingface.co", "https://hf-mirror.com"] {
        if !out.iter().any(|x| x == d) {
            out.push(d.to_string());
        }
    }
    out
}

pub async fn download_artifact_resumable(
    data_dir: &Path,
    model_id: &str,
    artifact: &GgufArtifactRef,
    display_name: &str,
    cancel: &Arc<AtomicBool>,
    mut on_progress: impl FnMut(DownloadEvent),
) -> Result<PathBuf, String> {
    let emit = |cb: &mut dyn FnMut(DownloadEvent), stage: DownloadStage, done: u64, total: u64, msg: String| {
        let pct = if total > 0 {
            (done as f32 / total as f32 * 100.0).clamp(0.0, 100.0)
        } else {
            0.0
        };
        cb(DownloadEvent {
            model_id: model_id.to_string(),
            stage,
            bytes_done: done,
            bytes_total: total,
            percent: pct,
            message: msg,
        });
    };

    let dir = models_root(data_dir);
    tokio::fs::create_dir_all(&dir)
        .await
        .map_err(|e| format!("Cannot create models directory: {e}"))?;

    let dest = dir.join(artifact.local_name());
    let partial = dir.join(format!("{}.partial", artifact.local_name()));
    let _download_guard = download_lock_for(&partial.to_string_lossy()).lock_owned().await;

    if dest.is_file() && receipt_matches(&dest, artifact.bytes, artifact.sha256) {
        emit(
            &mut on_progress,
            DownloadStage::Installed,
            artifact.bytes,
            artifact.bytes,
            format!("{display_name} verified & ready!"),
        );
        return Ok(dest);
    }

    // If a leftover partial is bigger than expected, discard it cleanly (Hex behavior)
    if partial.is_file() {
        if let Ok(m) = fs::metadata(&partial) {
            if m.len() > artifact.bytes {
                let _ = fs::remove_file(&partial);
            }
        }
    }

    let existing_len = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
    if existing_len == artifact.bytes {
        emit(
            &mut on_progress,
            DownloadStage::Verifying,
            artifact.bytes,
            artifact.bytes,
            format!("Verifying SHA-256 for {display_name}..."),
        );
        let p_check = partial.clone();
        let digest = tokio::task::spawn_blocking(move || sha256_file_hex(&p_check))
            .await
            .map_err(|e| e.to_string())??;
        if digest.eq_ignore_ascii_case(artifact.sha256) {
            tokio::fs::rename(&partial, &dest)
                .await
                .map_err(|e| e.to_string())?;
            write_artifact_receipt(&dest, artifact)?;
            emit(
                &mut on_progress,
                DownloadStage::Installed,
                artifact.bytes,
                artifact.bytes,
                format!("{display_name} verified & ready!"),
            );
            return Ok(dest);
        }
        let _ = fs::remove_file(&partial);
    }

    let client = reqwest::Client::builder()
        .user_agent("SeaVoice/0.1 (Hex-GGUF)")
        .connect_timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;

    let mut last_err = String::from("No mirrors available");
    let started = Instant::now();
    let mut session_bytes = 0u64;
    let mut last_emit = Instant::now() - Duration::from_secs(1);

    for endpoint in mirror_endpoints() {
        if cancel.load(Ordering::Relaxed) {
            emit(
                &mut on_progress,
                DownloadStage::Cancelled,
                existing_len,
                artifact.bytes,
                "Download cancelled (partial progress saved).".into(),
            );
            return Err("cancelled".into());
        }

        let cur_existing = fs::metadata(&partial).map(|m| m.len()).unwrap_or(0);
        let url = artifact.download_url(&endpoint);
        let mut req = client.get(&url);
        if cur_existing > 0 {
            req = req.header("Range", format!("bytes={cur_existing}-"));
        }

        emit(
            &mut on_progress,
            DownloadStage::Downloading,
            cur_existing,
            artifact.bytes,
            format!("Connecting to {}...", endpoint.trim_start_matches("https://")),
        );

        let resp = match req.send().await {
            Ok(r) if r.status().is_success() || r.status() == reqwest::StatusCode::PARTIAL_CONTENT => r,
            Ok(r) => {
                last_err = format!("{endpoint} returned HTTP {}", r.status());
                continue;
            }
            Err(e) => {
                last_err = format!("{endpoint}: {e}");
                continue;
            }
        };

        let resumed = resp.status() == reqwest::StatusCode::PARTIAL_CONTENT && cur_existing > 0;
        let mut done = if resumed { cur_existing } else { 0 };
        let mut out = if resumed {
            tokio::fs::OpenOptions::new()
                .append(true)
                .open(&partial)
                .await
                .map_err(|e| e.to_string())?
        } else {
            tokio::fs::File::create(&partial)
                .await
                .map_err(|e| e.to_string())?
        };

        let mut stream = resp.bytes_stream();
        let mut failed = false;
        let mut oversize = false;
        loop {
            let chunk_res = match tokio::time::timeout(READ_TIMEOUT, stream.next()).await {
                Ok(Some(c)) => c,
                Ok(None) => break,
                Err(_) => {
                    last_err = format!(
                        "Stream stalled: no data for {}s from {endpoint}",
                        READ_TIMEOUT.as_secs()
                    );
                    failed = true;
                    break;
                }
            };
            if cancel.load(Ordering::Relaxed) {
                let _ = out.flush().await;
                emit(
                    &mut on_progress,
                    DownloadStage::Cancelled,
                    done,
                    artifact.bytes,
                    "Download cancelled (partial progress kept for resume).".into(),
                );
                return Err("cancelled".into());
            }
            match chunk_res {
                Ok(chunk) => {
                    if chunk_exceeds_cap(done, chunk.len() as u64, artifact.bytes) {
                        // Server sent more than the pinned size: abort and drop
                        // the poisoned partial so resume cannot keep growing it.
                        last_err = format!(
                            "Oversize stream from {endpoint}: exceeds pinned {} bytes",
                            artifact.bytes
                        );
                        failed = true;
                        oversize = true;
                        break;
                    }
                    if let Err(e) = out.write_all(&chunk).await {
                        last_err = format!("Disk write error: {e}");
                        failed = true;
                        break;
                    }
                    let n = chunk.len() as u64;
                    done += n;
                    session_bytes += n;
                    if last_emit.elapsed() >= Duration::from_millis(200) {
                        last_emit = Instant::now();
                        let mbps = (session_bytes as f64 / (1024.0 * 1024.0))
                            / started.elapsed().as_secs_f64().max(0.2);
                        emit(
                            &mut on_progress,
                            DownloadStage::Downloading,
                            done.min(artifact.bytes),
                            artifact.bytes,
                            format!("{:.1} MB/s · {}", mbps, artifact.local_name()),
                        );
                    }
                }
                Err(e) => {
                    last_err = format!("Stream interrupted: {e}");
                    failed = true;
                    break;
                }
            }
        }
        let _ = out.flush().await;
        drop(out);
        if oversize {
            let _ = fs::remove_file(&partial);
        }

        if failed {
            continue;
        }
        if done != artifact.bytes {
            last_err = format!(
                "Incomplete file ({done} / {} bytes) from {endpoint}",
                artifact.bytes
            );
            continue;
        }

        // Full SHA-256 verification before atomic promotion (exact Hex rule!)
        emit(
            &mut on_progress,
            DownloadStage::Verifying,
            artifact.bytes,
            artifact.bytes,
            format!("Verifying SHA-256 for {display_name}..."),
        );
        let p_check = partial.clone();
        let digest = tokio::task::spawn_blocking(move || sha256_file_hex(&p_check))
            .await
            .map_err(|e| e.to_string())??;
        if !digest.eq_ignore_ascii_case(artifact.sha256) {
            let _ = fs::remove_file(&partial);
            last_err = format!("SHA-256 mismatch for {display_name}");
            continue;
        }

        tokio::fs::rename(&partial, &dest)
            .await
            .map_err(|e| format!("Failed to promote model file: {e}"))?;
        write_artifact_receipt(&dest, artifact)?;
        emit(
            &mut on_progress,
            DownloadStage::Installed,
            artifact.bytes,
            artifact.bytes,
            format!("{display_name} verified & ready!"),
        );
        return Ok(dest);
    }

    emit(
        &mut on_progress,
        DownloadStage::Error,
        fs::metadata(&partial).map(|m| m.len()).unwrap_or(0),
        artifact.bytes,
        format!("{last_err}. Check network/VPN and click Resume/Retry."),
    );
    Err(last_err)
}

pub async fn download_catalog_model(
    data_dir: &Path,
    model_id: &str,
    cancel: &Arc<AtomicBool>,
    on_progress: impl FnMut(DownloadEvent),
) -> Result<PathBuf, String> {
    let spec = find_catalog_model(model_id)
        .ok_or_else(|| format!("Unknown speech model '{model_id}'"))?;
    download_artifact_resumable(
        data_dir,
        spec.id,
        &spec.artifact,
        spec.name,
        cancel,
        on_progress,
    )
    .await
}

pub async fn download_silero_vad(
    data_dir: &Path,
    cancel: &Arc<AtomicBool>,
    on_progress: impl FnMut(DownloadEvent),
) -> Result<PathBuf, String> {
    download_artifact_resumable(
        data_dir,
        "silero_vad_v6",
        &SILERO_VAD_ARTIFACT,
        "Silero VAD v6.2",
        cancel,
        on_progress,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cap_rejects_only_beyond_pinned_size() {
        assert!(!chunk_exceeds_cap(0, 100, 100));
        assert!(!chunk_exceeds_cap(99, 1, 100));
        assert!(chunk_exceeds_cap(100, 1, 100));
        assert!(chunk_exceeds_cap(90, 11, 100));
        assert!(chunk_exceeds_cap(u64::MAX - 1, 10, u64::MAX));
    }

    #[test]
    fn same_model_shares_one_lock_different_models_do_not() {
        let a1 = download_lock_for("model-a.gguf.partial");
        let a2 = download_lock_for("model-a.gguf.partial");
        let b = download_lock_for("model-b.gguf.partial");
        assert!(Arc::ptr_eq(&a1, &a2));
        assert!(!Arc::ptr_eq(&a1, &b));
    }

    #[tokio::test]
    async fn per_model_lock_serializes_concurrent_downloads() {
        let lock = download_lock_for("serialize-test.gguf.partial");
        let guard = lock.clone().lock_owned().await;
        assert!(lock.clone().try_lock_owned().is_err());
        drop(guard);
        assert!(lock.try_lock_owned().is_ok());
    }
}
