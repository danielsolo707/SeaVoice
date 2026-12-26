//! Split out of `lib.rs` (mechanical move, no logic changes).

use super::*;

// ── Local OpenAI-Compatible Provider Auto-Discovery (LM Studio / Ollama / llama-server / Custom) ──

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiscoveredLocalModel {
    pub id: String,
    pub display_name: Option<String>,
    pub owned_by: Option<String>,
    pub loaded: Option<bool>,
    pub downloaded: Option<bool>,
    pub quantization: Option<String>,
    pub params: Option<String>,
    pub size_bytes: Option<u64>,
    pub max_context_length: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct DiscoveredLocalProvider {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) base_url: String,
    pub(crate) online: bool,
    pub(crate) cli_available: bool,
    pub(crate) latency_ms: Option<u64>,
    pub(crate) models: Vec<DiscoveredLocalModel>,
    pub(crate) active: bool,
    pub(crate) active_model: Option<String>,
    pub(crate) hint: String,
}

static LMS_CLI_CACHE: std::sync::OnceLock<Mutex<Option<(Instant, Option<PathBuf>)>>> =
    std::sync::OnceLock::new();

pub(crate) const LMS_LS_TIMEOUT: Duration = Duration::from_secs(8);
pub(crate) const LMS_SERVER_TIMEOUT: Duration = Duration::from_secs(12);
pub(crate) const LMS_LOAD_TIMEOUT: Duration = Duration::from_secs(60);
pub(crate) const LMS_UNLOAD_TIMEOUT: Duration = Duration::from_secs(8);

pub(crate) fn discover_lms_cli() -> Option<PathBuf> {
    if let Ok(env_p) = std::env::var("SEAVOICE_LMS_CLI") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    let cache = LMS_CLI_CACHE.get_or_init(|| Mutex::new(None));
    if let Some((at, cached)) = cache.lock().as_ref() {
        let ttl = if cached.is_some() {
            Duration::from_secs(300)
        } else {
            Duration::from_secs(30)
        };
        if at.elapsed() < ttl {
            if let Some(p) = cached {
                if p.is_file() || p.components().count() == 1 {
                    return Some(p.clone());
                }
            } else {
                return None;
            }
        }
    }
    let found = discover_lms_cli_uncached();
    *cache.lock() = Some((Instant::now(), found.clone()));
    found
}

fn discover_lms_cli_uncached() -> Option<PathBuf> {
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let p = PathBuf::from(home)
            .join(".lmstudio")
            .join("bin")
            .join("lms.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        let p = PathBuf::from(local)
            .join("LM-Studio")
            .join("app")
            .join("resources")
            .join("app")
            .join(".webpack")
            .join("lms.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    for name in ["lms.exe", "lms"] {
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

/// Run an `lms` CLI command with stdout capture and a hard timeout so a stalled Node CLI never hangs SeaVoice.
pub(crate) fn run_lms_hidden_capture_timeout(
    lms: &PathBuf,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    use std::io::Read;
    let mut cmd = std::process::Command::new(lms);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("lms spawn failed: {e}"))?;
    let mut out_pipe = child.stdout.take();
    let mut err_pipe = child.stderr.take();
    let out_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = out_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let err_reader = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(ref mut r) = err_pipe {
            let _ = r.read_to_end(&mut buf);
        }
        String::from_utf8_lossy(&buf).into_owned()
    });
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) => {
                let stdout = out_reader.join().unwrap_or_default();
                let stderr = err_reader.join().unwrap_or_default();
                if st.success() {
                    return Ok(stdout);
                }
                return Err(format!("lms {:?} failed: {}", args, stderr.trim()));
            }
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("lms {:?} timed out after {:?}", args, timeout));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            Err(e) => return Err(format!("lms wait failed: {e}")),
        }
    }
}

/// Run an `lms` command with a hard timeout so shutdown cleanup never hangs indefinitely.
pub(crate) fn run_lms_hidden_timeout(
    lms: &PathBuf,
    args: &[&str],
    timeout: Duration,
) -> Result<String, String> {
    let mut cmd = std::process::Command::new(lms);
    cmd.args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let mut child = cmd.spawn().map_err(|e| format!("lms spawn failed: {e}"))?;
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(st)) if st.success() => return Ok(String::new()),
            Ok(Some(st)) => return Err(format!("lms {:?} exited with {st}", args)),
            Ok(None) => {
                if started.elapsed() >= timeout {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(format!("lms {:?} timed out after {:?}", args, timeout));
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            Err(e) => return Err(format!("lms wait failed: {e}")),
        }
    }
}

pub(crate) fn parse_lms_ls_json(raw: &str) -> Vec<DiscoveredLocalModel> {
    // `lms ls --json` may print a status line like "Starting local model service..." before `[`
    let Some(start) = raw.find('[') else {
        return Vec::new();
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw[start..]) else {
        return Vec::new();
    };
    let Some(arr) = val.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr {
        let mtype = item["type"].as_str().unwrap_or("llm").to_ascii_lowercase();
        if mtype != "llm" && mtype != "vlm" {
            continue;
        }
        let Some(key) = item["modelKey"].as_str() else {
            continue;
        };
        let quant = item["quantization"]["name"]
            .as_str()
            .or_else(|| item["quantization"].as_str())
            .map(String::from);
        out.push(DiscoveredLocalModel {
            id: key.to_string(),
            display_name: item["displayName"].as_str().map(String::from),
            owned_by: item["publisher"].as_str().map(String::from),
            loaded: Some(false),
            downloaded: Some(true),
            quantization: quant,
            params: item["paramsString"].as_str().map(String::from),
            size_bytes: item["sizeBytes"].as_u64(),
            max_context_length: item["maxContextLength"].as_u64(),
        });
    }
    out
}

/// Fast LM Studio REST API unload (`POST /api/v1/models/unload`).
/// Returns `Ok(true)` if handled via HTTP, `Ok(false)` if endpoint unsupported (404/405/501) so caller falls back to CLI.
pub(crate) async fn lmstudio_rest_unload(
    client: &reqwest::Client,
    origin: &str,
    instance_id: &str,
) -> Result<bool, String> {
    let url = format!("{origin}/api/v1/models/unload");
    let resp = client
        .post(&url)
        .timeout(Duration::from_secs(10))
        .json(&json!({ "instance_id": instance_id }))
        .send()
        .await
        .map_err(|e| format!("LM Studio REST unload failed: {e}"))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(true);
    }
    if matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    ) {
        return Ok(false);
    }
    let body = resp.text().await.unwrap_or_default();
    Err(format!(
        "LM Studio REST unload HTTP {status}: {}",
        body.trim()
    ))
}

/// Fast LM Studio REST API load (`POST /api/v1/models/load`).
/// Returns `Ok(true)` if loaded via HTTP (~10x faster than spawning Node `lms.exe`),
/// `Ok(false)` if server doesn't expose v1 load API (caller falls back to `lms.exe`).
pub(crate) async fn lmstudio_rest_load(
    client: &reqwest::Client,
    origin: &str,
    model_id: &str,
) -> Result<bool, String> {
    let url = format!("{origin}/api/v1/models/load");
    let resp = client
        .post(&url)
        .timeout(LMS_LOAD_TIMEOUT)
        .json(&json!({
            "model": model_id,
            "context_length": 4096,
            "flash_attention": true,
        }))
        .send()
        .await
        .map_err(|e| format!("LM Studio REST load failed: {e}"))?;
    let status = resp.status();
    if status.is_success() {
        return Ok(true);
    }
    if matches!(
        status,
        StatusCode::NOT_FOUND | StatusCode::METHOD_NOT_ALLOWED | StatusCode::NOT_IMPLEMENTED
    ) {
        return Ok(false);
    }
    let body = resp.text().await.unwrap_or_default();
    Err(format!(
        "LM Studio REST load HTTP {status}: {}",
        body.trim()
    ))
}

/// Query currently loaded LM Studio model instance IDs via `/api/v0/models`.
/// Returns `Some(ids)` when HTTP succeeded, `None` when unreachable/timed out.
async fn lmstudio_loaded_ids(client: &reqwest::Client, origin: &str) -> Option<Vec<String>> {
    let resp = client
        .get(format!("{origin}/api/v0/models"))
        .timeout(Duration::from_millis(1200))
        .send()
        .await
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let val = resp.json::<Value>().await.ok()?;
    let arr = val["data"].as_array()?;
    let ids = arr
        .iter()
        .filter(|item| item["state"].as_str() == Some("loaded"))
        .filter_map(|item| item["id"].as_str().map(String::from))
        .collect();
    Some(ids)
}

pub(crate) async fn ensure_lmstudio_ready_and_loaded(
    st: &DaemonState,
    base_url: &str,
    model_id: &str,
) -> Result<bool, String> {
    // Serialize concurrent LM Studio load/unload calls so they never unload each other or double-spawn `lms`.
    let _op_guard = st.lmstudio_op_lock.lock().await;
    let base = base_url.trim().trim_end_matches('/');
    let origin = origin_from_base_url(base);

    // 1. Check if LM Studio server is already listening (fast HTTP probe)
    let mut online = st
        .local_http
        .get(format!("{base}/models"))
        .timeout(Duration::from_millis(900))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);

    // 2. If offline, auto-start LM Studio headless server via `lms server start` (bounded timeout)
    if !online {
        let Some(lms) = discover_lms_cli() else {
            return Err(
                "LM Studio CLI (`lms.exe`) not found and server is offline on port 1234".into(),
            );
        };
        let lms_clone = lms.clone();
        let started_ok = tokio::task::spawn_blocking(move || {
            run_lms_hidden_capture_timeout(&lms_clone, &["server", "start"], LMS_SERVER_TIMEOUT)
        })
        .await
        .map(|r| r.is_ok())
        .unwrap_or(false);
        for _ in 0..24 {
            tokio::time::sleep(Duration::from_millis(200)).await;
            if st
                .local_http
                .get(format!("{base}/models"))
                .timeout(Duration::from_millis(700))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false)
            {
                online = true;
                if started_ok {
                    st.lmstudio_server_started_by_us
                        .store(true, Ordering::SeqCst);
                }
                break;
            }
        }
    }

    if !online {
        return Err(
            "LM Studio server did not respond on 127.0.0.1:1234 after `lms server start`".into(),
        );
    }
    st.watchdog.heartbeat("lmstudio", "healthy");

    // 3. Check currently loaded models in VRAM via `/api/v0/models`
    let loaded_ids = lmstudio_loaded_ids(&st.local_http, &origin).await;
    if loaded_ids.is_none()
        && online
        && st.lmstudio_model_loaded_by_us.lock().as_deref() == Some(model_id)
    {
        // Server is online & likely busy serving inference — do NOT falsely reload an active model!
        return Ok(true);
    }
    let is_loaded = loaded_ids
        .as_ref()
        .map(|ids| ids.iter().any(|id| id == model_id))
        .unwrap_or(false);

    if is_loaded || model_id.trim().is_empty() {
        return Ok(is_loaded);
    }

    // 4. Unload ONLY other currently loaded models (never waste a slow CLI call when VRAM is already empty!)
    let other_loaded: Vec<String> = loaded_ids
        .unwrap_or_default()
        .into_iter()
        .filter(|id| id != model_id)
        .collect();
    if !other_loaded.is_empty() {
        let mut unloaded_via_rest = true;
        for other_id in &other_loaded {
            match lmstudio_rest_unload(&st.local_http, &origin, other_id).await {
                Ok(true) => {}
                Ok(false) => {
                    unloaded_via_rest = false;
                    break;
                }
                Err(e) => {
                    tracing::debug!("LM Studio REST unload warning for '{other_id}': {e}");
                    unloaded_via_rest = false;
                    break;
                }
            }
        }
        if !unloaded_via_rest {
            if let Some(lms) = discover_lms_cli() {
                let _ = tokio::task::spawn_blocking(move || {
                    run_lms_hidden_timeout(&lms, &["unload", "--all"], LMS_UNLOAD_TIMEOUT)
                })
                .await;
            }
        }
    }

    // 5. Try native REST API load first (~10x lower overhead than spawning `lms.exe`), fall back to CLI with timeout.
    st.log_event(
        "info",
        "lmstudio",
        format!("Loading '{model_id}' into LM Studio GPU memory..."),
        None,
        None,
    );
    let t0 = Instant::now();
    let rest_loaded = match lmstudio_rest_load(&st.local_http, &origin, model_id).await {
        Ok(true) => true,
        Ok(false) => false,
        Err(e) => {
            tracing::debug!("LM Studio REST load unavailable/failed, trying CLI fallback: {e}");
            false
        }
    };

    if !rest_loaded {
        let Some(lms) = discover_lms_cli() else {
            let msg = format!(
                "Model '{model_id}' is not loaded in LM Studio and `lms.exe` CLI was not found"
            );
            st.log_event(
                "error",
                "lmstudio",
                msg.clone(),
                None,
                Some(
                    "Open LM Studio and load the model manually, or install LM Studio CLI (`lms`)."
                        .into(),
                ),
            );
            return Err(msg);
        };
        let mid = model_id.to_string();
        let load_res = tokio::task::spawn_blocking(move || {
            match run_lms_hidden_capture_timeout(
                &lms,
                &[
                    "load",
                    &mid,
                    "--gpu",
                    "max",
                    "-c",
                    "4096",
                    "--parallel",
                    "4",
                    "--yes",
                    "--ttl",
                    "900",
                ],
                LMS_LOAD_TIMEOUT,
            ) {
                Ok(v) => Ok(v),
                Err(_) => run_lms_hidden_capture_timeout(
                    &lms,
                    &["load", &mid, "--yes", "--ttl", "900"],
                    LMS_LOAD_TIMEOUT,
                ),
            }
        })
        .await
        .map_err(|e| e.to_string())?;
        if let Err(err) = load_res {
            st.log_event(
                "error",
                "lmstudio",
                format!("Failed to load LM Studio model '{model_id}'"),
                Some(err.clone()),
                Some("Check free GPU VRAM (unload ASR or pick a smaller quant like Q3/Q4) and verify model exists in LM Studio.".into()),
            );
            return Err(err);
        }
    }

    let elapsed_ms = t0.elapsed().as_millis();
    *st.lmstudio_model_loaded_by_us.lock() = Some(model_id.to_string());
    st.watchdog.heartbeat("lmstudio", "healthy");
    st.log_event(
        "info",
        "lmstudio",
        format!(
            "LM Studio loaded '{model_id}' via {} ({elapsed_ms}ms)",
            if rest_loaded { "REST API" } else { "lms CLI" }
        ),
        None,
        None,
    );
    Ok(true)
}

pub(crate) fn origin_from_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    trimmed
        .strip_suffix("/v1")
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_string()
}

pub(crate) async fn get_cached_lms_disk_models(
    st: &DaemonState,
    force: bool,
) -> Vec<DiscoveredLocalModel> {
    if !force {
        if let Some((at, cached)) = st.lms_disk_cache.lock().clone() {
            if at.elapsed() < Duration::from_secs(60) {
                return cached;
            }
        }
    }
    let Some(lms) = discover_lms_cli() else {
        return Vec::new();
    };
    let parsed = match tokio::task::spawn_blocking(move || {
        run_lms_hidden_capture_timeout(&lms, &["ls", "--json"], LMS_LS_TIMEOUT)
    })
    .await
    {
        Ok(Ok(raw)) => parse_lms_ls_json(&raw),
        Ok(Err(e)) => {
            st.log_event(
                "warn",
                "lmstudio",
                "lms ls --json returned an error",
                Some(e),
                None,
            );
            Vec::new()
        }
        Err(_) => Vec::new(),
    };
    *st.lms_disk_cache.lock() = Some((Instant::now(), parsed.clone()));
    parsed
}

pub(crate) async fn probe_local_provider(
    client: &reqwest::Client,
    id: &str,
    name: &str,
    base_url: &str,
    api_key: Option<&str>,
    hint: &str,
    active_provider_id: &str,
    active_model: &str,
    disk_models: Option<&[DiscoveredLocalModel]>,
) -> DiscoveredLocalProvider {
    let base = base_url.trim().trim_end_matches('/').to_string();
    let t0 = Instant::now();
    let models_url = format!("{base}/models");
    let mut req = client.get(&models_url).timeout(Duration::from_millis(650));
    if let Some(k) = api_key.filter(|k| !k.is_empty()) {
        req = req.bearer_auth(k);
    }

    let mut online = false;
    let mut latency_ms = None;
    let mut models: Vec<DiscoveredLocalModel> = Vec::new();
    let cli_available = id == "lmstudio" && discover_lms_cli().is_some();

    if let Ok(resp) = req.send().await {
        if resp.status().is_success() {
            online = true;
            latency_ms = Some(t0.elapsed().as_millis() as u64);
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val["data"].as_array() {
                    for item in arr {
                        if let Some(mid) = item["id"].as_str() {
                            let low = mid.to_ascii_lowercase();
                            // Filter out embedding-only models from translation dropdowns when possible
                            if low.contains("embed") || low.contains("bge-") {
                                continue;
                            }
                            models.push(DiscoveredLocalModel {
                                id: mid.to_string(),
                                display_name: None,
                                owned_by: item["owned_by"].as_str().map(String::from),
                                loaded: None,
                                downloaded: Some(true),
                                quantization: None,
                                params: None,
                                size_bytes: None,
                                max_context_length: None,
                            });
                        }
                    }
                }
            }
        }
    }

    // LM Studio native `/api/v0/models` metadata enrichment (loaded state, quant, context length)
    if id == "lmstudio" {
        let origin = origin_from_base_url(&base);
        if let Ok(resp) = client
            .get(format!("{origin}/api/v0/models"))
            .timeout(Duration::from_millis(1200))
            .send()
            .await
        {
            if resp.status().is_success() {
                if !online {
                    online = true;
                    latency_ms = Some(t0.elapsed().as_millis() as u64);
                }
                if let Ok(val) = resp.json::<Value>().await {
                    if let Some(arr) = val["data"].as_array() {
                        let mut meta_map: HashMap<
                            String,
                            (bool, Option<String>, Option<u64>, String),
                        > = HashMap::new();
                        for item in arr {
                            let Some(mid) = item["id"].as_str() else {
                                continue;
                            };
                            let mtype = item["type"].as_str().unwrap_or("llm").to_ascii_lowercase();
                            if mtype == "embeddings" {
                                continue;
                            }
                            let loaded = item["state"].as_str() == Some("loaded");
                            let quant = item["quantization"].as_str().map(String::from);
                            let ctx = item["max_context_length"].as_u64();
                            meta_map.insert(mid.to_string(), (loaded, quant, ctx, mtype));
                        }
                        if models.is_empty() && !meta_map.is_empty() {
                            for (mid, (loaded, quant, ctx, _)) in &meta_map {
                                models.push(DiscoveredLocalModel {
                                    id: mid.clone(),
                                    display_name: None,
                                    owned_by: Some("lmstudio".into()),
                                    loaded: Some(*loaded),
                                    downloaded: Some(true),
                                    quantization: quant.clone(),
                                    params: None,
                                    size_bytes: None,
                                    max_context_length: *ctx,
                                });
                            }
                        } else {
                            for m in &mut models {
                                if let Some((loaded, quant, ctx, _)) = meta_map.get(&m.id) {
                                    m.loaded = Some(*loaded);
                                    m.quantization = quant.clone();
                                    m.max_context_length = *ctx;
                                }
                            }
                        }
                    }
                }
            }
        }

        // Merge cached downloaded LM Studio models from disk (fast — no subprocess on regular polls!)
        if let Some(disk_list) = disk_models {
            for dm in disk_list {
                if let Some(existing) = models.iter_mut().find(|m| m.id == dm.id) {
                    if existing.display_name.is_none() {
                        existing.display_name = dm.display_name.clone();
                    }
                    if existing.quantization.is_none() {
                        existing.quantization = dm.quantization.clone();
                    }
                    if existing.params.is_none() {
                        existing.params = dm.params.clone();
                    }
                    if existing.size_bytes.is_none() {
                        existing.size_bytes = dm.size_bytes;
                    }
                    if existing.max_context_length.is_none() {
                        existing.max_context_length = dm.max_context_length;
                    }
                } else {
                    models.push(dm.clone());
                }
            }
        }
    }

    // Ollama native `/api/tags` fallback if /v1/models returned empty
    if id == "ollama" && models.is_empty() {
        let origin = origin_from_base_url(&base);
        if let Ok(resp) = client
            .get(format!("{origin}/api/tags"))
            .timeout(Duration::from_millis(550))
            .send()
            .await
        {
            if resp.status().is_success() {
                if !online {
                    online = true;
                    latency_ms = Some(t0.elapsed().as_millis() as u64);
                }
                if let Ok(val) = resp.json::<Value>().await {
                    if let Some(arr) = val["models"].as_array() {
                        for item in arr {
                            if let Some(mname) = item["name"].as_str() {
                                models.push(DiscoveredLocalModel {
                                    id: mname.to_string(),
                                    display_name: None,
                                    owned_by: Some("ollama".into()),
                                    loaded: Some(true),
                                    downloaded: Some(true),
                                    quantization: item["details"]["quantization_level"]
                                        .as_str()
                                        .map(String::from),
                                    params: item["details"]["parameter_size"]
                                        .as_str()
                                        .map(String::from),
                                    size_bytes: item["size"].as_u64(),
                                    max_context_length: None,
                                });
                            }
                        }
                    }
                }
            }
        }
    }

    // Put loaded models first, then alphabetical
    models.sort_by(|a, b| {
        let la = a.loaded.unwrap_or(false);
        let lb = b.loaded.unwrap_or(false);
        lb.cmp(&la).then_with(|| a.id.cmp(&b.id))
    });

    let is_active = active_provider_id == id;
    DiscoveredLocalProvider {
        id: id.to_string(),
        name: name.to_string(),
        base_url: base,
        online,
        cli_available,
        latency_ms,
        models,
        active: is_active,
        active_model: if is_active {
            Some(active_model.to_string())
        } else {
            None
        },
        hint: hint.to_string(),
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct LocalProvidersQuery {
    pub(crate) lmstudio_url: Option<String>,
    pub(crate) ollama_url: Option<String>,
    pub(crate) custom_url: Option<String>,
    pub(crate) force: Option<bool>,
}

/// List all installed local GGUF translation/LLM models (from `manifest.json` + disk scan under `models/gguf/`).
pub(crate) fn list_installed_local_gguf_llms(st: &DaemonState) -> Vec<InstalledModelRecord> {
    let asr_files: Vec<&'static str> = engine_transcribe::CATALOG_MODELS
        .iter()
        .map(|m| m.artifact.filename)
        .collect();
    st.models.list_local_llm_models(&asr_files)
}

/// Resolve a requested `local-gguf` model identifier (exact ID, case-insensitive ID, filename stem,
/// or fallback to first downloaded local LLM GGUF when empty/"default").
pub(crate) fn resolve_local_gguf_model(
    st: &DaemonState,
    requested: &str,
) -> Option<InstalledModelRecord> {
    let list = list_installed_local_gguf_llms(st);
    let needle = requested.trim();
    if needle.is_empty() || needle.eq_ignore_ascii_case("default") {
        return list.into_iter().next();
    }
    // 1. Exact ID match
    if let Some(m) = list.iter().find(|r| r.id == needle) {
        return Some(m.clone());
    }
    // 2. Case-insensitive ID or filename/stem match
    let low = needle.to_ascii_lowercase();
    if let Some(m) = list.iter().find(|r| {
        r.id.eq_ignore_ascii_case(&low)
            || std::path::Path::new(&r.file_path)
                .file_name()
                .and_then(|s| s.to_str())
                .is_some_and(|f| f.eq_ignore_ascii_case(&low))
            || std::path::Path::new(&r.file_path)
                .file_stem()
                .and_then(|s| s.to_str())
                .is_some_and(|f| f.eq_ignore_ascii_case(&low))
    }) {
        return Some(m.clone());
    }
    // 3. Direct path match if caller passed the full file path (e.g. legacy llama-server /v1/models id)
    if let Some(m) = list
        .iter()
        .find(|r| r.file_path.eq_ignore_ascii_case(needle))
    {
        return Some(m.clone());
    }
    None
}

/// Ensure bundled `llama-server` is running and has `requested_model` loaded and passing `/health`.
/// Serialized via `st.llm_op_lock` so concurrent clicks or parallel live translation lines never race.
/// Returns `(base_url, resolved_model_id, active_device, fallback_reason)`.
pub(crate) async fn ensure_local_gguf_ready_and_loaded(
    st: &DaemonState,
    requested_model: &str,
) -> Result<(String, String, Option<String>, Option<String>), String> {
    let _op_guard = st.llm_op_lock.lock().await;
    let rec = resolve_local_gguf_model(st, requested_model).ok_or_else(|| {
        if requested_model.trim().is_empty() {
            "No local GGUF translation model is installed yet. Download one in Local Models → Download Manager.".to_string()
        } else {
            format!(
                "Local GGUF model '{}' was not found on disk. Download or import it in Local Models → Download Manager.",
                requested_model.trim()
            )
        }
    })?;

    // Fast path: already running this exact model and answering /health!
    let already = {
        let mut mgr = st.llm_mgr.lock();
        if mgr.is_running()
            && (mgr.model_id.as_deref() == Some(rec.id.as_str())
                || mgr
                    .model_path
                    .as_ref()
                    .is_some_and(|p| p.to_string_lossy().eq_ignore_ascii_case(&rec.file_path)))
        {
            mgr.base_url()
                .map(|url| (url, mgr.active_device.clone(), mgr.fallback_reason.clone()))
        } else {
            None
        }
    };
    if let Some((url, dev, fb)) = already {
        let origin = origin_from_base_url(&url);
        let healthy = st
            .local_http
            .get(format!("{origin}/health"))
            .timeout(Duration::from_millis(900))
            .send()
            .await
            .map(|r| r.status().is_success())
            .unwrap_or(false);
        if healthy {
            return Ok((url, rec.id, dev, fb));
        }
    }

    st.log_event(
        "info",
        "llama-server",
        format!("Starting built-in llama-server for '{}'...", rec.id),
        Some(rec.file_path.clone()),
        None,
    );
    let device_mode = st.pipeline_cfg.lock().compute_device_mode.clone();
    let hw = st
        .hardware_cache
        .lock()
        .as_ref()
        .map(|(_, h)| h.clone())
        .unwrap_or_else(probe_local_hardware);
    let data_dir = st.data_dir.clone();
    let model_id = rec.id.clone();
    let gguf_path = PathBuf::from(&rec.file_path);
    let t0 = Instant::now();

    // Note: keep `llm_mgr` lock only during the blocking spawn/health wait while `llm_op_lock`
    // serializes callers; `start_with_mode` stops any previous server cleanly before spawning.
    let res = tokio::task::spawn_blocking(move || {
        let mut tmp_mgr = LocalLlmServerManager::default();
        let port = tmp_mgr.start_with_mode(
            &data_dir,
            &model_id,
            &gguf_path,
            &device_mode,
            hw.has_vulkan,
            hw.vram_free_mb,
        )?;
        Ok::<(LocalLlmServerManager, u16), String>((tmp_mgr, port))
    })
    .await
    .unwrap_or_else(|e| Err(format!("llama-server launch task failed: {e}")));

    match res {
        Ok((new_mgr, port)) => {
            let dev = new_mgr.active_device.clone();
            let fb = new_mgr.fallback_reason.clone();
            let ngl = new_mgr.active_ngl;
            {
                let mut guard = st.llm_mgr.lock();
                guard.stop();
                *guard = new_mgr;
            }
            let base_url = format!("http://127.0.0.1:{port}/v1");
            let elapsed_ms = t0.elapsed().as_millis();
            st.log_event(
                "info",
                "llama-server",
                format!(
                    "Built-in llama-server ready for '{}' on {} ({elapsed_ms}ms)",
                    rec.id,
                    dev.as_deref().unwrap_or("local")
                ),
                Some(format!("Port: {port} · ngl: {:?} · {base_url}", ngl)),
                fb.clone(),
            );
            Ok((base_url, rec.id, dev, fb))
        }
        Err(err) => {
            st.log_event(
                "error",
                "llama-server",
                format!("Failed to start built-in llama-server for '{}'", rec.id),
                Some(err.clone()),
                Some("Check free GPU VRAM or switch Compute Device to Auto / CPU in Settings → Local AI.".into()),
            );
            Err(err)
        }
    }
}

pub(crate) async fn api_local_providers(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<LocalProvidersQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let pipe = st.pipeline_cfg.lock().clone();
    let lm_cred = st.vault.get_provider("lmstudio").ok().flatten();
    let ol_cred = st.vault.get_provider("ollama").ok().flatten();
    let custom_cred = st.vault.get_provider("openai-compatible").ok().flatten();

    let lm_url = q
        .lmstudio_url
        .filter(|s| !s.trim().is_empty())
        .or_else(|| lm_cred.as_ref().and_then(|c| c.base_url.clone()))
        .unwrap_or_else(|| "http://127.0.0.1:1234/v1".into());
    let ol_url = q
        .ollama_url
        .filter(|s| !s.trim().is_empty())
        .or_else(|| ol_cred.as_ref().and_then(|c| c.base_url.clone()))
        .unwrap_or_else(|| "http://127.0.0.1:11434/v1".into());
    let (llama_url, llama_running_model, llama_device) = {
        let mut mgr = st.llm_mgr.lock();
        let url = mgr
            .base_url()
            .unwrap_or_else(|| "http://127.0.0.1:8080/v1".into());
        let running_id = if mgr.is_running() {
            mgr.model_id.clone()
        } else {
            None
        };
        let dev = mgr.active_device.clone();
        (url, running_id, dev)
    };
    let custom_url_opt = q
        .custom_url
        .filter(|s| !s.trim().is_empty())
        .or_else(|| custom_cred.as_ref().and_then(|c| c.base_url.clone()));

    let local_gguf_records = list_installed_local_gguf_llms(&st);
    let catalog_names: HashMap<String, String> = builtin_downloadable_catalog()
        .into_iter()
        .map(|c| (c.id, c.name))
        .collect();
    let local_gguf_models: Vec<DiscoveredLocalModel> = local_gguf_records
        .iter()
        .map(|rec| {
            let is_loaded = llama_running_model
                .as_deref()
                .is_some_and(|rid| rid.eq_ignore_ascii_case(&rec.id));
            DiscoveredLocalModel {
                id: rec.id.clone(),
                display_name: catalog_names.get(&rec.id).cloned(),
                owned_by: Some("local-gguf".into()),
                loaded: Some(is_loaded),
                downloaded: Some(true),
                quantization: (!rec.quant.is_empty()).then(|| rec.quant.clone()),
                params: None,
                size_bytes: Some(rec.size_bytes),
                max_context_length: Some(4096),
            }
        })
        .collect();
    let llama_bin_found = discover_llama_server(&st.data_dir).is_some();

    // Probe disk models & live HTTP endpoints concurrently so discovery finishes in max(t) instead of sum(t).
    let (disk_models, p_ol, mut p_llama) = tokio::join!(
        get_cached_lms_disk_models(&st, q.force.unwrap_or(false)),
        probe_local_provider(
            &st.local_http,
            "ollama",
            "Ollama",
            &ol_url,
            ol_cred.as_ref().map(|c| c.api_key.as_str()),
            "Run `ollama serve` locally on port 11434",
            &pipe.translation_provider_id,
            &pipe.translation_model,
            None,
        ),
        probe_local_provider(
            &st.local_http,
            "local-gguf",
            "Built-in Local GGUF (llama-server)",
            &llama_url,
            None,
            "Runs downloaded GGUF translation models directly on Vulkan GPU or CPU — no external app needed",
            &pipe.translation_provider_id,
            &pipe.translation_model,
            None,
        ),
    );
    p_llama.cli_available = llama_bin_found;
    if let Some(dev) = llama_device {
        if p_llama.online {
            p_llama.hint = format!("Running on {dev} · {}", p_llama.base_url);
        }
    }
    // Replace raw Windows path ids reported by older llama-server instances with our clean manifest IDs,
    // and merge all downloaded local GGUF translation models so users can 1-click Load & Use them!
    if !local_gguf_models.is_empty() {
        p_llama.models.retain(|m| {
            !m.id.contains('\\')
                && !m.id.contains('/')
                && !local_gguf_models
                    .iter()
                    .any(|dm| dm.id.eq_ignore_ascii_case(&m.id))
        });
        for dm in local_gguf_models {
            p_llama.models.push(dm);
        }
        p_llama.models.sort_by(|a, b| {
            let la = a.loaded.unwrap_or(false);
            let lb = b.loaded.unwrap_or(false);
            lb.cmp(&la).then_with(|| a.id.cmp(&b.id))
        });
    }
    let p_lm = probe_local_provider(
        &st.local_http,
        "lmstudio",
        "LM Studio",
        &lm_url,
        lm_cred.as_ref().map(|c| c.api_key.as_str()),
        "LM Studio → Developer → Start Server (default port 1234)",
        &pipe.translation_provider_id,
        &pipe.translation_model,
        Some(&disk_models),
    )
    .await;

    let mut providers = vec![p_lm, p_ol, p_llama];
    if let Some(curl) = custom_url_opt {
        if curl != lm_url && curl != ol_url && curl != llama_url {
            let p_custom = probe_local_provider(
                &st.local_http,
                "openai-compatible",
                "Custom Local Server",
                &curl,
                custom_cred.as_ref().map(|c| c.api_key.as_str()),
                "Any OpenAI-compatible local endpoint (/v1/models)",
                &pipe.translation_provider_id,
                &pipe.translation_model,
                None,
            )
            .await;
            providers.push(p_custom);
        }
    }

    Json(json!({
        "ok": true,
        "bootstrap_in_progress": st.bootstrap_in_progress.load(Ordering::Relaxed),
        "active_tier": pipe.translation_tier,
        "active_provider_id": pipe.translation_provider_id,
        "active_model": pipe.translation_model,
        "providers": providers,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct LocalProviderUnloadReq {
    pub(crate) provider_id: String,
    pub(crate) model: Option<String>,
}

pub(crate) async fn api_local_provider_unload(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<LocalProviderUnloadReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if req.provider_id == "lmstudio" {
        let _op_guard = st.lmstudio_op_lock.lock().await;
        let lm_base = st
            .vault
            .get_provider("lmstudio")
            .ok()
            .flatten()
            .and_then(|c| c.base_url)
            .unwrap_or_else(|| "http://127.0.0.1:1234/v1".into());
        let origin = origin_from_base_url(&lm_base);
        let target = req.model.clone().filter(|s| !s.trim().is_empty());

        // Fast path: native LM Studio REST API unload (no slow Node CLI startup!).
        let rest_res = if let Some(ref m) = target {
            lmstudio_rest_unload(&st.local_http, &origin, m).await
        } else if let Some(ids) = lmstudio_loaded_ids(&st.local_http, &origin).await {
            if ids.is_empty() {
                Ok(true) // Nothing loaded — instant no-op!
            } else {
                let mut all_ok = true;
                for id in &ids {
                    match lmstudio_rest_unload(&st.local_http, &origin, id).await {
                        Ok(true) => {}
                        _ => {
                            all_ok = false;
                            break;
                        }
                    }
                }
                Ok(all_ok)
            }
        } else {
            Ok(false)
        };

        let res: Result<String, String> = match rest_res {
            Ok(true) => Ok("rest".into()),
            _ => {
                let Some(lms) = discover_lms_cli() else {
                    let err =
                        "LM Studio CLI (`lms.exe`) not found — unload the model inside LM Studio."
                            .to_string();
                    st.log_event("error", "lmstudio", err.clone(), None, None);
                    return (
                        StatusCode::BAD_REQUEST,
                        Json(json!({ "ok": false, "error": err })),
                    )
                        .into_response();
                };
                let t_cli = target.clone();
                tokio::task::spawn_blocking(move || {
                    if let Some(m) = t_cli {
                        run_lms_hidden_timeout(&lms, &["unload", &m], LMS_UNLOAD_TIMEOUT)
                    } else {
                        run_lms_hidden_timeout(&lms, &["unload", "--all"], LMS_UNLOAD_TIMEOUT)
                    }
                })
                .await
                .unwrap_or_else(|e| Err(e.to_string()))
            }
        };
        return match res {
            Ok(_) => {
                *st.lmstudio_model_loaded_by_us.lock() = None;
                st.log_event(
                    "info",
                    "lmstudio",
                    format!(
                        "Unloaded LM Studio model ({}) and freed VRAM",
                        req.model.as_deref().unwrap_or("all")
                    ),
                    None,
                    None,
                );
                Json(json!({ "ok": true, "unloaded": req.model.unwrap_or_else(|| "all".into()) }))
                    .into_response()
            }
            Err(e) => {
                st.log_event(
                    "error",
                    "lmstudio",
                    "LM Studio unload failed",
                    Some(e.clone()),
                    None,
                );
                (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": e })),
                )
                    .into_response()
            }
        };
    }
    if req.provider_id == "local-gguf" {
        let stopped = st.llm_mgr.lock().stop();
        st.log_event(
            "info",
            "llama-server",
            "Stopped local llama-server to free VRAM",
            None,
            None,
        );
        return Json(json!({ "ok": true, "stopped": stopped })).into_response();
    }
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct AsrLoadReq {
    pub(crate) model_id: String,
}

pub(crate) async fn api_asr_load(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AsrLoadReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let model_id = req.model_id.trim().to_string();
    if model_id.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "model_id required" })),
        )
            .into_response();
    }
    // Fast single-model integrity gate — avoids scanning all 21 catalog models on every load!
    if let Some(entry) =
        engine_transcribe::check_single_catalog_model_status(&st.data_dir, &model_id)
    {
        if entry.status == "incomplete" {
            let err = format!(
                "Model '{}' has an incomplete download ({}). Resume or clean it first.",
                entry.name,
                entry.issues.join("; ")
            );
            st.log_event(
                "error",
                "integrity",
                err.clone(),
                Some(entry.incomplete_files.join(", ")),
                Some("Open Speech Model Picker and click Resume or Clean.".into()),
            );
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "ok": false,
                    "integrity_status": "incomplete",
                    "issues": entry.issues,
                    "incomplete_files": entry.incomplete_files,
                    "error": err
                })),
            )
                .into_response();
        }
    }

    st.log_event(
        "info",
        "asr",
        format!("Loading '{model_id}' in pure-Rust transcribe.cpp engine..."),
        None,
        None,
    );
    let eng = st.transcribe.clone();
    let ddir = st.data_dir.clone();
    let mid = model_id.clone();
    let pref = engine_transcribe::BackendPreference::from_mode_str(
        &st.pipeline_cfg.lock().compute_device_mode,
    );
    let res = tokio::task::spawn_blocking(move || {
        eng.load_model_with_preference(&ddir, &mid, pref, false)
    })
    .await
    .unwrap_or_else(|e| Err(format!("Load thread failed: {e}")));

    match res {
        Ok(status) => {
            {
                let mut pipe = st.pipeline_cfg.lock();
                pipe.asr_tier = "local".into();
                pipe.asr_provider_id = "transcribe-cpp".into();
                pipe.asr_model = model_id.clone();
            }
            *st.last_pipeline_error.lock() = None;
            save_persisted_settings(&st);
            st.log_event(
                "info",
                "asr",
                format!(
                    "Loaded '{}' on {} ({}ms)",
                    status.model_name.as_deref().unwrap_or(&model_id),
                    status.device_name,
                    status.load_ms.unwrap_or(0)
                ),
                Some(format!(
                    "Backend: {} · VAD: {}",
                    status.backend, status.vad_loaded
                )),
                None,
            );
            Json(json!({
                "ok": true,
                "outputs": {
                    "model_id": status.model_id,
                    "backend": status.backend,
                    "device": status.device_name,
                    "elapsed_ms": status.load_ms.unwrap_or(0),
                    "vad_loaded": status.vad_loaded,
                },
                "config": st.pipeline_cfg.lock().clone()
            }))
            .into_response()
        }
        Err(err) => {
            st.log_event(
                "error",
                "asr",
                format!("Failed to load '{model_id}'"),
                Some(err.clone()),
                Some(
                    "Ensure the GGUF model is verified on disk or imported via Add model file..."
                        .into(),
                ),
            );
            (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": err })),
            )
                .into_response()
        }
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct AsrUnloadReq {
    #[allow(dead_code)]
    pub(crate) model_id: Option<String>,
    #[serde(default)]
    pub(crate) sync: bool,
}

pub(crate) async fn api_asr_unload(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<AsrUnloadReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let sync = body.map(|b| b.0.sync).unwrap_or(false);
    let unloaded = if sync {
        let eng = st.transcribe.clone();
        tokio::task::spawn_blocking(move || eng.unload_sync())
            .await
            .ok()
            .flatten()
    } else {
        st.transcribe.unload()
    };
    st.log_event(
        "info",
        "asr",
        match &unloaded {
            Some(id) => format!("Unloaded speech model '{id}' and freed native memory"),
            None => "Speech engine already idle".into(),
        },
        None,
        None,
    );
    Json(json!({ "ok": true, "outputs": { "unloaded": unloaded } })).into_response()
}

pub(crate) async fn api_diagnostics_logs(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let events: Vec<DiagnosticEvent> = st.diagnostics_log.lock().iter().rev().cloned().collect();
    let error_count = events.iter().filter(|e| e.level == "error").count();
    Json(json!({
        "ok": true,
        "error_count": error_count,
        "events": events,
    }))
    .into_response()
}

pub(crate) async fn api_diagnostics_clear(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    st.diagnostics_log.lock().clear();
    *st.last_pipeline_error.lock() = None;
    Json(json!({ "ok": true })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct LocalProviderConnectReq {
    pub(crate) provider_id: String,
    pub(crate) base_url: Option<String>,
    pub(crate) model: String,
    pub(crate) api_key: Option<String>,
    pub(crate) auto_load: Option<bool>,
}

pub(crate) async fn api_local_provider_connect(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<LocalProviderConnectReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let pid = req.provider_id.trim().to_string();
    let model = req.model.trim().to_string();
    if pid.is_empty() || model.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "provider_id and model are required" })),
        )
            .into_response();
    }
    let mut base_url = req
        .base_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_base_url(&pid).to_string());
    let mut resolved_model = model.clone();
    let key = req
        .api_key
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| match pid.as_str() {
            "lmstudio" => "lm-studio".into(),
            "ollama" => "ollama".into(),
            _ => "local".into(),
        });

    let mut lm_warning: Option<String> = None;
    let mut loaded_now = false;
    let mut active_device: Option<String> = None;
    if pid == "lmstudio" && req.auto_load.unwrap_or(true) {
        match ensure_lmstudio_ready_and_loaded(&st, &base_url, &resolved_model).await {
            Ok(loaded) => loaded_now = loaded,
            Err(e) => lm_warning = Some(e),
        }
    } else if pid == "local-gguf" && req.auto_load.unwrap_or(true) {
        match ensure_local_gguf_ready_and_loaded(&st, &resolved_model).await {
            Ok((live_url, clean_id, dev, fb)) => {
                base_url = live_url;
                resolved_model = clean_id;
                loaded_now = true;
                active_device = dev;
                lm_warning = fb;
            }
            Err(e) => {
                return (
                    StatusCode::BAD_GATEWAY,
                    Json(json!({ "ok": false, "error": e })),
                )
                    .into_response();
            }
        }
    }

    // For `local-gguf`, never persist an ephemeral random port as a static base_url in vault.json!
    let vault_base = if pid == "local-gguf" {
        None
    } else {
        Some(base_url.clone())
    };
    let _ = st.vault.set_provider(&ProviderCredential {
        provider_id: pid.clone(),
        api_key: key,
        base_url: vault_base,
        default_model: Some(resolved_model.clone()),
    });

    let (prev_key, prev_tier, updated_cfg) = {
        let mut cfg = st.pipeline_cfg.lock();
        let prev_key = crate::pipeline::route_key_of(
            &cfg.translation_provider_id,
            &cfg.translation_model,
            cfg.translation_variant.as_deref(),
        );
        let prev_tier = cfg.translation_tier.clone();
        cfg.translation_tier = "local".into();
        cfg.translation_provider_id = pid.clone();
        cfg.translation_model = resolved_model.clone();
        cfg.translation_variant = None;
        cfg.fallback_chain = crate::pipeline::normalize_fallback_chain(&cfg);
        cfg.fallback_provider_id = cfg.fallback_chain.first().map(|h| h.provider_id.clone());
        cfg.fallback_model = cfg.fallback_chain.first().map(|h| h.model.clone());
        (prev_key, prev_tier, cfg.clone())
    };
    *st.last_pipeline_error.lock() = None;
    save_persisted_settings(&st);
    let new_key = crate::pipeline::route_key_of(&pid, &resolved_model, None);
    st.record_route_success(&new_key);
    if prev_key != new_key || prev_tier != "local" {
        // Switching the primary to this local route mid-session: abort/re-dispatch
        // queued & in-flight lines, notify UI, and reconcile any stranded lines.
        st.bump_config_gen();
        st.emit_provider_event(
            "route.config_switched",
            json!({
                "provider_id": pid,
                "model": resolved_model,
                "variant": Value::Null,
            }),
        );
    }
    crate::pipeline::reconcile_pending_translations(st.clone());

    Json(json!({
        "ok": true,
        "provider_id": pid,
        "base_url": base_url,
        "model": resolved_model,
        "loaded": loaded_now,
        "device": active_device,
        "warning": lm_warning,
        "config": updated_cfg,
    }))
    .into_response()
}

/// Smart Local Mode Bootstrap (`POST /api/local/bootstrap`):
/// 1. Starts Local CUDA GPU Worker for Speech-to-Text (ASR) if not running + binds `asr_tier = "local"`
/// 2. Auto-starts LM Studio headless server (`lms server start`) + auto-loads selected/first downloaded LLM model (`lms load`)
#[derive(Deserialize, Default)]
pub(crate) struct LocalBootstrapReq {
    pub(crate) asr_model: Option<String>,
    pub(crate) llm_model: Option<String>,
    pub(crate) start_gpu_worker: Option<bool>,
    pub(crate) start_lmstudio: Option<bool>,
}

pub(crate) struct BootstrapGuard<'a>(&'a AtomicBool);
impl Drop for BootstrapGuard<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub(crate) async fn api_local_bootstrap(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<LocalBootstrapReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    // Deduplicate concurrent bootstrap requests so we never spawn duplicate GPU workers or `lms` calls
    if st
        .bootstrap_in_progress
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Json(json!({
            "ok": true,
            "in_progress": true,
            "gpu_worker_ready": true,
            "lmstudio_ready": false,
            "warnings": [],
            "config": st.pipeline_cfg.lock().clone(),
        }))
        .into_response();
    }
    let _guard = BootstrapGuard(&st.bootstrap_in_progress);
    let req = body.map(|b| b.0).unwrap_or_default();
    let (asr_is_local, llm_is_lmstudio, llm_is_local_gguf, current_local_model) = {
        let pipe = st.pipeline_cfg.lock();
        let asr_loc = pipe.asr_tier == "local";
        let lm_loc = pipe.translation_tier == "local" && pipe.translation_provider_id == "lmstudio";
        let gguf_loc =
            pipe.translation_tier == "local" && pipe.translation_provider_id == "local-gguf";
        let m = if (lm_loc || gguf_loc)
            && !pipe.translation_model.is_empty()
            && pipe.translation_model != "deepseek-flash"
        {
            pipe.translation_model.clone()
        } else {
            String::new()
        };
        (asr_loc, lm_loc, gguf_loc, m)
    };
    let want_worker = req.start_gpu_worker.unwrap_or(asr_is_local);
    let want_lm = req.start_lmstudio.unwrap_or(llm_is_lmstudio);
    let want_gguf = llm_is_local_gguf && !want_lm;
    let mut warnings: Vec<String> = Vec::new();

    // Run ASR + Silero VAD load and LM Studio server/model startup IN PARALLEL for near-2x faster boot!
    let asr_task = async {
        if !want_worker {
            return (None, None);
        }
        let verified_list = live_pro::verify_asr_models(&st.data_dir);
        let chosen_asr = {
            let mut pipe = st.pipeline_cfg.lock();
            pipe.asr_tier = "local".into();
            pipe.asr_provider_id = "transcribe-cpp".into();
            if let Some(am) = req.asr_model.clone().filter(|s| !s.trim().is_empty()) {
                pipe.asr_model = am;
            }
            let is_verified = verified_list
                .iter()
                .any(|m| m.id == pipe.asr_model && m.status == "verified");
            if !is_verified {
                let preferred = ["qwen3_asr06_b", "parakeet_unified_en", "parakeet_v3"];
                let fallback = preferred
                    .iter()
                    .find_map(|pid| {
                        verified_list
                            .iter()
                            .find(|m| m.id == *pid && m.status == "verified")
                    })
                    .or_else(|| verified_list.iter().find(|m| m.status == "verified"));
                if let Some(good) = fallback {
                    let old = pipe.asr_model.clone();
                    if !old.is_empty() && old != good.id {
                        st.log_event(
                            "info",
                            "asr",
                            format!(
                                "Auto-selected verified GGUF model '{}' (replacing '{old}')",
                                good.name
                            ),
                            None,
                            None,
                        );
                    }
                    pipe.asr_model = good.id.clone();
                }
            }
            pipe.asr_model.clone()
        };

        let eng = st.transcribe.clone();
        let ddir = st.data_dir.clone();
        let mid = chosen_asr.clone();
        let pref = engine_transcribe::BackendPreference::from_mode_str(
            &st.pipeline_cfg.lock().compute_device_mode,
        );
        match tokio::task::spawn_blocking(move || {
            let _ = eng.ensure_vad(&ddir);
            eng.load_model_with_preference(&ddir, &mid, pref, false)
        })
        .await
        .unwrap_or_else(|e| Err(format!("ASR thread error: {e}")))
        {
            Ok(status) => {
                let hw = probe_local_hardware();
                let wh = json!({
                    "ok": true,
                    "engine": "transcribe.cpp (pure Rust)",
                    "gpu_name": status.device_name,
                    "vram_total_mb": hw.vram_total_mb,
                    "vram_free_mb": hw.vram_free_mb,
                    "backend": status.backend,
                    "backend_requested": status.backend_requested,
                    "fallback_reason": status.fallback_reason,
                    "is_gpu": status.is_gpu,
                    "vad_loaded": status.vad_loaded,
                    "asr_backends": ["transcribe-cpp", "silero-vad-v6.2"],
                    "loaded_models": status.model_id.into_iter().collect::<Vec<_>>(),
                    "load_ms": status.load_ms,
                });
                st.watchdog.heartbeat("asr", "healthy");
                st.log_event(
                    "info",
                    "asr",
                    format!(
                        "Native Rust engine ready: '{}' ({}ms)",
                        chosen_asr,
                        status.load_ms.unwrap_or(0)
                    ),
                    None,
                    None,
                );
                (Some(wh), None)
            }
            Err(e) => {
                st.watchdog.mark_error("asr", "degraded", e.clone());
                st.log_event(
                    "warn",
                    "asr",
                    format!("Could not auto-load '{chosen_asr}'"),
                    Some(e.clone()),
                    Some(
                        "Open Speech Model Picker to download or select a verified GGUF model."
                            .into(),
                    ),
                );
                (None, Some(format!("Speech engine: {e}")))
            }
        }
    };

    let lm_task = async {
        let mut lm_model_used = req
            .llm_model
            .clone()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| current_local_model.clone());
        if want_gguf {
            return match ensure_local_gguf_ready_and_loaded(&st, &lm_model_used).await {
                Ok((_, resolved_id, _, fb)) => {
                    let mut pipe = st.pipeline_cfg.lock();
                    pipe.translation_tier = "local".into();
                    pipe.translation_provider_id = "local-gguf".into();
                    pipe.translation_model = resolved_id.clone();
                    (true, resolved_id, None, fb)
                }
                Err(e) => (
                    false,
                    lm_model_used,
                    None,
                    Some(format!("Built-in llama-server: {e}")),
                ),
            };
        }
        if !want_lm {
            return (false, lm_model_used, None, None);
        }
        let lm_base = st
            .vault
            .get_provider("lmstudio")
            .ok()
            .flatten()
            .and_then(|c| c.base_url)
            .unwrap_or_else(|| "http://127.0.0.1:1234/v1".into());

        if lm_model_used.is_empty() {
            if let Some(lms) = discover_lms_cli() {
                if let Ok(Ok(raw)) = tokio::task::spawn_blocking(move || {
                    run_lms_hidden_capture_timeout(&lms, &["ls", "--json"], LMS_LS_TIMEOUT)
                })
                .await
                {
                    if let Some(first) = parse_lms_ls_json(&raw).into_iter().next() {
                        lm_model_used = first.id;
                    }
                }
            }
        }

        match ensure_lmstudio_ready_and_loaded(&st, &lm_base, &lm_model_used).await {
            Ok(_) => {
                let _ = st.vault.set_provider(&ProviderCredential {
                    provider_id: "lmstudio".into(),
                    api_key: "lm-studio".into(),
                    base_url: Some(lm_base),
                    default_model: (!lm_model_used.is_empty()).then(|| lm_model_used.clone()),
                });
                let mut pipe = st.pipeline_cfg.lock();
                let prev_key = crate::pipeline::route_key_of(
                    &pipe.translation_provider_id,
                    &pipe.translation_model,
                    pipe.translation_variant.as_deref(),
                );
                let prev_tier = pipe.translation_tier.clone();
                pipe.translation_tier = "local".into();
                pipe.translation_provider_id = "lmstudio".into();
                if !lm_model_used.is_empty() {
                    pipe.translation_model = lm_model_used.clone();
                }
                pipe.translation_variant = None;
                pipe.fallback_chain = crate::pipeline::normalize_fallback_chain(&pipe);
                pipe.fallback_provider_id = pipe.fallback_chain.first().map(|h| h.provider_id.clone());
                pipe.fallback_model = pipe.fallback_chain.first().map(|h| h.model.clone());
                let new_key = crate::pipeline::route_key_of(
                    &pipe.translation_provider_id,
                    &pipe.translation_model,
                    None,
                );
                (true, lm_model_used, Some((prev_key, prev_tier, new_key, pipe.translation_model.clone())), None)
            }
            Err(e) => (false, lm_model_used, None, Some(format!("LM Studio: {e}"))),
        }
    };

    let ((worker_health, asr_warn), (lm_online, lm_model_used, lm_switched, lm_warn)) =
        tokio::join!(asr_task, lm_task);
    if let Some(w) = asr_warn {
        warnings.push(w);
    }
    if let Some(w) = lm_warn {
        warnings.push(w);
    }

    *st.last_pipeline_error.lock() = None;
    save_persisted_settings(&st);
    if let Some((prev_key, prev_tier, new_key, new_model)) = lm_switched {
        st.record_route_success(&new_key);
        if prev_key != new_key || prev_tier != "local" {
            st.bump_config_gen();
            st.emit_provider_event(
                "route.config_switched",
                json!({
                    "provider_id": "lmstudio",
                    "model": new_model,
                    "variant": Value::Null,
                }),
            );
        }
        crate::pipeline::reconcile_pending_translations(st.clone());
    }
    let final_cfg = st.pipeline_cfg.lock().clone();

    Json(json!({
        "ok": worker_health.is_some() || lm_online,
        "gpu_worker_ready": worker_health.is_some(),
        "worker_health": worker_health,
        "lmstudio_ready": lm_online,
        "lmstudio_model": lm_model_used,
        "warnings": warnings,
        "config": final_cfg,
    }))
    .into_response()
}


