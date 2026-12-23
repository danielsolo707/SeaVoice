//! Supervised Local CUDA GPU Worker & Tier-3 Cloud GPU Lifecycle Manager:
//! - Spawns `workers/gpu-worker` (`python -m seavoice_worker.server`) inside a Win32 Kill-On-Close Job Object
//! - Auto-discovers Python virtualenv with CUDA PyTorch + faster-whisper
//! - Manages Tier-3 Cloud GPU connection config (Colab Bridge / Modal / RunPod / BYO Node) + budget & auto-idle guard

use engine_local_models::{free_localhost_port, ManagedProcess};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::time::Duration;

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

#[derive(Default)]
pub struct LocalWorkerManager {
    proc: Option<ManagedProcess>,
    pub python_path: Option<PathBuf>,
    pub worker_dir: Option<PathBuf>,
    pub auth_token: String,
}

impl LocalWorkerManager {
    pub fn is_running(&mut self) -> bool {
        self.proc.as_mut().map(|p| p.is_running()).unwrap_or(false)
    }

    pub fn port(&self) -> Option<u16> {
        self.proc.as_ref().map(|p| p.port)
    }

    pub fn pid(&self) -> Option<u32> {
        self.proc.as_ref().and_then(|p| p.pid())
    }

    pub fn stop(&mut self) -> bool {
        if let Some(mut p) = self.proc.take() {
            p.stop();
            true
        } else {
            false
        }
    }

    pub fn start(&mut self, preferred_port: Option<u16>) -> Result<(u16, String, PathBuf), String> {
        if self.is_running() {
            if let Some(port) = self.port() {
                return Ok((
                    port,
                    self.auth_token.clone(),
                    self.python_path.clone().unwrap_or_default(),
                ));
            }
        }
        let worker_dir = discover_worker_dir()
            .ok_or_else(|| "Could not locate SeaVoice workers/gpu-worker directory".to_string())?;
        let python = discover_python_executable(&worker_dir)
            .ok_or_else(|| "Could not locate Python interpreter (set SEAVOICE_PYTHON)".to_string())?;

        let port = match preferred_port {
            Some(p) if p > 0 => p,
            _ => free_localhost_port().map_err(|e| e.to_string())?,
        };
        let token = format!("sv-local-{}", std::process::id());
        let args = vec![
            "-m".into(),
            "seavoice_worker.server".into(),
            "--host".into(),
            "127.0.0.1".into(),
            "--port".into(),
            port.to_string(),
            "--token".into(),
            token.clone(),
        ];
        let envs = vec![
            ("PYTHONPATH".into(), worker_dir.to_string_lossy().into_owned()),
            ("PYTHONIOENCODING".into(), "utf-8".into()),
        ];

        let managed = ManagedProcess::spawn_with_env(
            "seavoice-gpu-worker",
            &python,
            &args,
            &envs,
            Some(&worker_dir),
            port,
        )
        .map_err(|e| format!("Failed to spawn local GPU worker: {e}"))?;

        self.proc = Some(managed);
        self.python_path = Some(python.clone());
        self.worker_dir = Some(worker_dir);
        self.auth_token = token.clone();
        Ok((port, token, python))
    }
}

pub fn discover_worker_dir() -> Option<PathBuf> {
    if let Ok(env_dir) = std::env::var("SEAVOICE_WORKER_DIR") {
        let p = PathBuf::from(env_dir);
        if p.join("seavoice_worker").is_dir() {
            return Some(p);
        }
    }
    let mut candidates = Vec::new();
    if let Ok(cwd) = std::env::current_dir() {
        candidates.push(cwd.join("workers").join("gpu-worker"));
        if let Some(parent) = cwd.parent() {
            candidates.push(parent.join("SeaVoice").join("workers").join("gpu-worker"));
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        for anc in exe.ancestors().take(5) {
            candidates.push(anc.join("workers").join("gpu-worker"));
        }
    }
    candidates
        .into_iter()
        .find(|p| p.join("seavoice_worker").is_dir())
}

pub fn discover_python_executable(worker_dir: &Path) -> Option<PathBuf> {
    if let Ok(env_py) = std::env::var("SEAVOICE_PYTHON") {
        let p = PathBuf::from(env_py);
        if p.is_file() {
            return Some(p);
        }
    }
    let mut candidates = vec![worker_dir.join(".venv").join("Scripts").join("python.exe")];
    if let Some(repo_root) = worker_dir.parent().and_then(|p| p.parent()) {
        candidates.push(repo_root.join(".venv").join("Scripts").join("python.exe"));
        if let Some(workspace_parent) = repo_root.parent() {
            candidates.push(
                workspace_parent
                    .join("LiveTranslate")
                    .join(".venv")
                    .join("Scripts")
                    .join("python.exe"),
            );
        }
    }
    for c in candidates {
        if c.is_file() {
            return Some(c);
        }
    }
    // Fallback to system python on PATH
    for name in ["python.exe", "python", "python3"] {
        if let Ok(out) = std::process::Command::new(name).arg("--version").output() {
            if out.status.success() {
                return Some(PathBuf::from(name));
            }
        }
    }
    None
}

pub async fn probe_worker_health(
    http: &reqwest::Client,
    endpoint_url: &str,
    auth_token: &str,
) -> Option<Value> {
    let url = format!("{}/health", endpoint_url.trim_end_matches('/'));
    let mut req = http.get(&url).timeout(Duration::from_secs(3));
    if !auth_token.is_empty() {
        req = req.bearer_auth(auth_token);
    }
    let resp = req.send().await.ok()?;
    if !resp.status().is_success() {
        return None;
    }
    resp.json::<Value>().await.ok()
}

pub fn build_colab_bootstrap(idle_min: u32) -> Value {
    let token = format!(
        "sv-colab-{:x}",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(1)
    );
    let idle_sec = idle_min.max(2) * 60;
    let colab_url = format!(
        "https://colab.research.google.com/create#seavoice_port=18790&token={token}&idle_sec={idle_sec}"
    );
    let script = format!(
        "# SeaVoice Tier-3 One-Click Cloud GPU Worker\n\
         !pip -q install faster-whisper soundfile\n\
         import os; os.environ['SEAVOICE_WORKER_TOKEN'] = '{token}'\n\
         !wget -q -O /usr/local/bin/cloudflared https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64 && chmod +x /usr/local/bin/cloudflared\n\
         !python -m seavoice_worker.server --host 0.0.0.0 --port 8890 --token {token} --idle-shutdown-sec {idle_sec} &\n\
         !cloudflared tunnel --url http://127.0.0.1:8890\n"
    );
    json!({
        "token": token,
        "idle_minutes": idle_min,
        "colab_url": colab_url,
        "bootstrap_script": script,
    })
}
