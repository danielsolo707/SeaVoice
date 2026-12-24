//! Local runtime supervision for the live-only build:
//! - `WorkerRuntimeConfig`: persisted endpoint/budget settings (kept for
//!   settings.json compatibility and cloud ASR token lookup).
//! - `LocalLlmServerManager`: supervises a local `llama-server` process.
//! The Python GPU worker, Colab bridge, and serverless provisioning that
//! used to live here were removed in the v0.2.0 live-only focus cut.

use engine_local_models::{free_localhost_port, ManagedProcess};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkerRuntimeConfig {
    pub backend: String, // "local" | "colab-bridge" | "modal" | "runpod" | "byo-node"
    pub endpoint_url: String,
    pub auth_token: String,
    pub budget_cap_usd: f32,
    pub idle_shutdown_min: u32,
}

impl Default for WorkerRuntimeConfig {
    fn default() -> Self {
        Self {
            backend: "local".into(),
            endpoint_url: "http://127.0.0.1:8890".into(),
            auth_token: String::new(),
            budget_cap_usd: 5.0,
            idle_shutdown_min: 10,
        }
    }
}

// ── Local GGUF Translation/LLM Runtime Supervisor (`llama-server` via Win32 Job-Object) ──

#[derive(Default)]
pub struct LocalLlmServerManager {
    proc: Option<ManagedProcess>,
    pub model_id: Option<String>,
    pub model_path: Option<PathBuf>,
}

impl LocalLlmServerManager {
    pub fn is_running(&mut self) -> bool {
        self.proc.as_mut().map(|p| p.is_running()).unwrap_or(false)
    }

    pub fn base_url(&mut self) -> Option<String> {
        if self.is_running() {
            self.proc
                .as_ref()
                .map(|p| format!("http://127.0.0.1:{}/v1", p.port))
        } else {
            None
        }
    }

    pub fn port(&self) -> Option<u16> {
        self.proc.as_ref().map(|p| p.port)
    }

    pub fn stop(&mut self) -> bool {
        if let Some(mut p) = self.proc.take() {
            p.stop();
            self.model_id = None;
            self.model_path = None;
            true
        } else {
            false
        }
    }

    pub fn start(
        &mut self,
        data_dir: &Path,
        model_id: &str,
        gguf_path: &Path,
    ) -> Result<u16, String> {
        if !gguf_path.is_file() {
            return Err(format!(
                "GGUF model file not found: {}",
                gguf_path.display()
            ));
        }
        let exe = discover_llama_server(data_dir).ok_or_else(|| {
            "llama-server.exe not found (place in %LOCALAPPDATA%\\SeaVoice\\bin\\ or set SEAVOICE_LLAMA_SERVER)".to_string()
        })?;
        self.stop();
        let port = free_localhost_port().map_err(|e| e.to_string())?;
        let args = vec![
            "--model".into(),
            gguf_path.to_string_lossy().into_owned(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "-ngl".into(),
            "99".into(),
            "-c".into(),
            "2048".into(),
        ];
        let proc = ManagedProcess::spawn("seavoice-llama-server", &exe, &args, port)
            .map_err(|e| format!("Failed to start llama-server: {e}"))?;
        self.proc = Some(proc);
        self.model_id = Some(model_id.to_string());
        self.model_path = Some(gguf_path.to_path_buf());
        Ok(port)
    }
}

pub fn discover_llama_server(data_dir: &Path) -> Option<PathBuf> {
    if let Ok(env_bin) = std::env::var("SEAVOICE_LLAMA_SERVER") {
        let p = PathBuf::from(env_bin);
        if p.is_file() {
            return Some(p);
        }
    }
    let local_bin = data_dir.join("bin").join("llama-server.exe");
    if local_bin.is_file() {
        return Some(local_bin);
    }
    for name in ["llama-server.exe", "llama-server"] {
        if let Ok(out) = std::process::Command::new(name).arg("--version").output() {
            if out.status.success() {
                return Some(PathBuf::from(name));
            }
        }
    }
    None
}
