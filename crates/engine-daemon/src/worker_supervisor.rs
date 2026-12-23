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

fn score_python_for_gpu_asr(python: &Path) -> u32 {
    let mut cmd = std::process::Command::new(python);
    cmd.args([
        "-c",
        "import importlib.util as u; s=(15 if u.find_spec('funasr') else 0)+(10 if u.find_spec('faster_whisper') else 0); t=__import__('torch') if u.find_spec('torch') else None; s+=(25 if (t and t.cuda.is_available()) else (5 if t else 0)); print(max(1, s))",
    ]);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    match cmd.output() {
        Ok(out) if out.status.success() => String::from_utf8_lossy(&out.stdout)
            .trim()
            .parse::<u32>()
            .unwrap_or(1),
        _ => 0,
    }
}

fn strip_win_unc_prefix(p: PathBuf) -> PathBuf {
    let s = p.to_string_lossy();
    if let Some(stripped) = s.strip_prefix(r"\\?\") {
        PathBuf::from(stripped)
    } else {
        p
    }
}

pub fn discover_python_executable(worker_dir: &Path) -> Option<PathBuf> {
    if let Ok(env_py) = std::env::var("SEAVOICE_PYTHON") {
        let p = PathBuf::from(env_py);
        if p.is_file() {
            return Some(p);
        }
    }
    let abs_worker = strip_win_unc_prefix(
        std::fs::canonicalize(worker_dir).unwrap_or_else(|_| worker_dir.to_path_buf()),
    );
    let mut candidates = vec![abs_worker.join(".venv").join("Scripts").join("python.exe")];
    if let Some(repo_root) = abs_worker.parent().and_then(|p| p.parent()) {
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
    let mut best: Option<(u32, PathBuf)> = None;
    for c in candidates {
        if c.is_file() {
            let score = score_python_for_gpu_asr(&c);
            if best.as_ref().map(|(bs, _)| score > *bs).unwrap_or(true) {
                best = Some((score, c));
            }
        }
    }
    for name in ["python.exe", "python", "python3"] {
        let p = PathBuf::from(name);
        let score = score_python_for_gpu_asr(&p);
        if score > 0 && best.as_ref().map(|(bs, _)| score > *bs).unwrap_or(true) {
            best = Some((score, p));
        }
    }
    best.filter(|(s, _)| *s > 0).map(|(_, p)| p)
}

pub async fn probe_worker_health(
    http: &reqwest::Client,
    endpoint_url: &str,
    auth_token: &str,
) -> Option<Value> {
    let trimmed = endpoint_url.trim_end_matches('/');
    let url = format!("{trimmed}/health");
    let lower = trimmed.to_ascii_lowercase();
    let is_loopback = lower.contains("://127.0.0.1")
        || lower.contains("://localhost")
        || lower.contains("://[::1]");
    let timeout = if is_loopback {
        Duration::from_millis(350)
    } else {
        Duration::from_secs(3)
    };
    let mut req = http.get(&url).timeout(timeout);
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

    pub fn start(&mut self, data_dir: &Path, model_id: &str, gguf_path: &Path) -> Result<u16, String> {
        if !gguf_path.is_file() {
            return Err(format!("GGUF model file not found: {}", gguf_path.display()));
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

/// Direct serverless GPU provisioning helper (RunPod / Modal REST API via DPAPI-stored credentials).
pub async fn provision_serverless_gpu(
    http: &reqwest::Client,
    backend: &str,
    api_key: &str,
    gpu_type: &str,
    endpoint_hint: Option<&str>,
) -> Result<Value, String> {
    if api_key.trim().is_empty() {
        return Err(format!("Connect '{backend}' API key in Tier-2 DPAPI Vault first"));
    }
    match backend {
        "runpod" => {
            // Query RunPod GraphQL API for active pods / verify key cleanly
            let resp = http
                .post("https://api.runpod.io/graphql")
                .bearer_auth(api_key)
                .json(&json!({
                    "query": "query { myself { id pods { id name runtime { gpus { id } } } } }"
                }))
                .timeout(Duration::from_secs(12))
                .send()
                .await
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("RunPod API HTTP {}", resp.status()));
            }
            let body: Value = resp.json().await.map_err(|e| e.to_string())?;
            Ok(json!({
                "ok": true,
                "backend": "runpod",
                "gpu_type": gpu_type,
                "account": body["data"]["myself"],
                "endpoint_url": endpoint_hint.unwrap_or(""),
            }))
        }
        "modal" => {
            let url = endpoint_hint
                .filter(|u| !u.trim().is_empty())
                .ok_or_else(|| "Provide your deployed Modal worker HTTPS URL (e.g. https://*.modal.run)".to_string())?;
            let health = probe_worker_health(http, url, api_key).await;
            Ok(json!({
                "ok": health.is_some(),
                "backend": "modal",
                "endpoint_url": url,
                "health": health,
            }))
        }
        other => Err(format!("Unsupported serverless backend for direct provisioning: {other}")),
    }
}
