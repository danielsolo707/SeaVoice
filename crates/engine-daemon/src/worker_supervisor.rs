//! Local runtime supervision for the live-only build:
//! - `WorkerRuntimeConfig`: persisted endpoint/budget settings (kept for
//!   settings.json compatibility and cloud ASR token lookup).
//! - `LocalLlmServerManager`: supervises a local `llama-server` process with
//!   discrete Vulkan GPU auto-selection, `--alias`, stderr diagnostics, and
//!   real `/health` readiness polling before returning.

use engine_local_models::{free_localhost_port, ManagedProcess};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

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

/// Probe `llama-server --list-devices` once and choose the strongest discrete GPU
/// (e.g., `Vulkan1` = NVIDIA RTX 4070 Laptop GPU instead of `Vulkan0` = Intel iGPU).
pub fn detect_preferred_llama_device(exe: &Path) -> Option<(String, String)> {
    static CACHED: OnceLock<Option<(String, String)>> = OnceLock::new();
    CACHED
        .get_or_init(|| {
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("--list-devices")
                .stdin(std::process::Stdio::null())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
            }
            let out = cmd.output().ok()?;
            let combined = format!(
                "{}\n{}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let mut best: Option<(u8, String, String)> = None;
            for line in combined.lines() {
                let trimmed = line.trim();
                let Some((id_raw, desc_raw)) = trimmed.split_once(':') else {
                    continue;
                };
                let dev_id = id_raw.trim();
                if !(dev_id.starts_with("Vulkan")
                    || dev_id.starts_with("CUDA")
                    || dev_id.starts_with("ROCm")
                    || dev_id.starts_with("Metal"))
                {
                    continue;
                }
                let desc = desc_raw.trim().to_string();
                let low = desc.to_ascii_lowercase();
                // Lower rank = higher preference.
                let rank = if low.contains("microsoft basic") || low.contains("llvmpipe") {
                    9u8
                } else if low.contains("nvidia")
                    || low.contains("geforce")
                    || low.contains("rtx")
                    || low.contains("gtx")
                    || low.contains("quadro")
                {
                    0u8
                } else if low.contains("radeon rx")
                    || (low.contains("amd") && !low.contains("graphics"))
                {
                    1u8
                } else if low.contains("arc") {
                    2u8
                } else if low.contains("intel") {
                    4u8 // Integrated GPU fallback if no discrete GPU present
                } else {
                    3u8
                };
                if best.as_ref().is_none_or(|(r, _, _)| rank < *r) {
                    best = Some((rank, dev_id.to_string(), desc));
                }
            }
            best.map(|(_, id, desc)| (id, desc))
        })
        .clone()
}

/// Synchronously poll `http://127.0.0.1:{port}/health` until `llama-server` returns HTTP 200
/// (`{"status":"ok"}`), returning immediately if the child process exits prematurely.
fn wait_for_llama_health(
    proc: &mut ManagedProcess,
    port: u16,
    timeout: Duration,
) -> Result<(), String> {
    let addr = SocketAddr::from(([127, 0, 0, 1], port));
    let started = Instant::now();
    while started.elapsed() < timeout {
        if !proc.is_running() {
            let err_tail = proc.recent_stderr();
            return Err(if err_tail.is_empty() {
                "llama-server exited during model load".into()
            } else {
                format!("llama-server exited during model load: {err_tail}")
            });
        }
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(300)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(400)));
            let _ = stream.set_write_timeout(Some(Duration::from_millis(400)));
            let req = format!(
                "GET /health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            );
            if stream.write_all(req.as_bytes()).is_ok() {
                let mut buf = [0u8; 512];
                if let Ok(n) = stream.read(&mut buf) {
                    let resp = String::from_utf8_lossy(&buf[..n]);
                    if resp.starts_with("HTTP/1.1 200") || resp.starts_with("HTTP/1.0 200") {
                        return Ok(());
                    }
                    // HTTP 503 = {"error":{"code":503,"message":"Loading model"}} -> keep waiting!
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    let err_tail = proc.recent_stderr();
    Err(if err_tail.is_empty() {
        format!(
            "llama-server did not become ready on port {port} within {}s",
            timeout.as_secs()
        )
    } else {
        format!(
            "llama-server timed out after {}s: {err_tail}",
            timeout.as_secs()
        )
    })
}

// ── Local GGUF Translation/LLM Runtime Supervisor (`llama-server` via Win32 Job-Object) ──

#[derive(Default)]
pub struct LocalLlmServerManager {
    proc: Option<ManagedProcess>,
    pub model_id: Option<String>,
    pub model_path: Option<PathBuf>,
    pub active_ngl: Option<i32>,
    pub active_device: Option<String>,
    pub fallback_reason: Option<String>,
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
            self.active_ngl = None;
            self.active_device = None;
            self.fallback_reason = None;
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
        self.start_with_mode(data_dir, model_id, gguf_path, "auto", true, 0)
    }

    /// Launch bundled `llama-server.exe` with discrete Vulkan GPU selection, `--alias`,
    /// real `/health` readiness waiting (up to 60s), and smart GPU -> CPU fallback.
    pub fn start_with_mode(
        &mut self,
        data_dir: &Path,
        model_id: &str,
        gguf_path: &Path,
        device_mode: &str,
        has_vulkan_gpu: bool,
        vram_free_mb: u64,
    ) -> Result<u16, String> {
        if !gguf_path.is_file() {
            return Err(format!(
                "GGUF model file not found: {}",
                gguf_path.display()
            ));
        }
        let exe = discover_llama_server(data_dir).ok_or_else(|| {
            "Bundled llama-server.exe not found in runtime/llama-server/ (or set SEAVOICE_LLAMA_SERVER)".to_string()
        })?;
        self.stop();

        let mode = device_mode.trim().to_ascii_lowercase();
        let prefer_gpu = match mode.as_str() {
            "cpu" => false,
            "gpu" | "vulkan" => true,
            _ => has_vulkan_gpu && (vram_free_mb == 0 || vram_free_mb >= 1024),
        };
        let preferred_dev = if prefer_gpu {
            detect_preferred_llama_device(&exe)
        } else {
            None
        };
        let gpu_ngl = 99i32;
        let ready_timeout = Duration::from_secs(60);

        let spawn_and_wait =
            |ngl: i32, dev_id: Option<&str>, use_fa: bool| -> Result<(ManagedProcess, u16), String> {
                let port = free_localhost_port().map_err(|e| e.to_string())?;
                let mut args = vec![
                    "--model".into(),
                    gguf_path.to_string_lossy().into_owned(),
                    "--alias".into(),
                    model_id.to_string(),
                    "--host".into(),
                    "127.0.0.1".into(),
                    "--port".into(),
                    port.to_string(),
                    "-ngl".into(),
                    ngl.to_string(),
                    "-c".into(),
                    "4096".into(),
                    "--parallel".into(),
                    "2".into(),
                ];
                if let Some(d) = dev_id {
                    args.push("--device".into());
                    args.push(d.to_string());
                }
                if use_fa {
                    args.push("-fa".into());
                    args.push("on".into());
                }
                let mut proc = ManagedProcess::spawn("seavoice-llama-server", &exe, &args, port)
                    .map_err(|e| format!("Failed to start llama-server (-ngl {ngl}): {e}"))?;
                match wait_for_llama_health(&mut proc, port, ready_timeout) {
                    Ok(()) => Ok((proc, port)),
                    Err(err) => {
                        proc.stop();
                        Err(err)
                    }
                }
            };

        let (proc, port, chosen_ngl, chosen_device, fallback_reason) = if prefer_gpu {
            let dev_id_opt = preferred_dev.as_ref().map(|(id, _)| id.as_str());
            let dev_label = preferred_dev
                .as_ref()
                .map(|(id, desc)| format!("{desc} ({id})"))
                .unwrap_or_else(|| "Vulkan GPU".into());
            match spawn_and_wait(gpu_ngl, dev_id_opt, true)
                .or_else(|first_err| {
                    tracing::warn!(
                        "llama-server GPU launch attempt 1 failed ({first_err}); retrying without -fa/--device"
                    );
                    spawn_and_wait(gpu_ngl, None, false)
                }) {
                Ok((gpu_proc, gpu_port)) => (gpu_proc, gpu_port, gpu_ngl, dev_label, None),
                Err(gpu_err) => {
                    if mode == "gpu" || mode == "vulkan" {
                        return Err(format!("llama-server GPU launch failed: {gpu_err}"));
                    }
                    tracing::warn!(
                        "llama-server GPU launch failed ({gpu_err}); retrying on CPU (-ngl 0)"
                    );
                    let (cpu_proc, cpu_port) = spawn_and_wait(0, None, false)?;
                    (
                        cpu_proc,
                        cpu_port,
                        0,
                        "CPU".into(),
                        Some(format!(
                            "llama-server fell back to CPU (-ngl 0): {gpu_err}"
                        )),
                    )
                }
            }
        } else {
            let reason = if mode == "cpu" {
                None
            } else if !has_vulkan_gpu {
                Some("No Vulkan GPU driver detected — running llama-server on CPU".into())
            } else {
                Some(format!(
                    "Low free VRAM ({vram_free_mb} MB) — running llama-server on CPU"
                ))
            };
            let (cpu_proc, cpu_port) = spawn_and_wait(0, None, false)?;
            (cpu_proc, cpu_port, 0, "CPU".into(), reason)
        };

        self.proc = Some(proc);
        self.model_id = Some(model_id.to_string());
        self.model_path = Some(gguf_path.to_path_buf());
        self.active_ngl = Some(chosen_ngl);
        self.active_device = Some(chosen_device);
        self.fallback_reason = fallback_reason;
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
    // Primary path: pre-bundled next to SeaVoice.exe (`runtime/llama-server/llama-server.exe`).
    if let Some(bundled) = engine_local_models::resolve_bundled_file("llama-server/llama-server.exe")
    {
        return Some(bundled);
    }
    // Legacy compatibility fallback for pre-v0.2.1 installs.
    let local_bin = data_dir.join("bin").join("llama-server.exe");
    if local_bin.is_file() {
        return Some(local_bin);
    }
    for name in ["llama-server.exe", "llama-server"] {
        let mut cmd = std::process::Command::new(name);
        cmd.arg("--version");
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(0x0800_0000);
        }
        if let Ok(out) = cmd.output() {
            if out.status.success() {
                return Some(PathBuf::from(name));
            }
        }
    }
    None
}
