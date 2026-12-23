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

pub(crate) fn discover_lms_cli() -> Option<PathBuf> {
    if let Ok(env_p) = std::env::var("SEAVOICE_LMS_CLI") {
        let p = PathBuf::from(env_p);
        if p.is_file() {
            return Some(p);
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE").or_else(|_| std::env::var("HOME")) {
        let p = PathBuf::from(home).join(".lmstudio").join("bin").join("lms.exe");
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

pub(crate) fn run_lms_hidden(lms: &PathBuf, args: &[&str]) -> Result<String, String> {
    let mut cmd = std::process::Command::new(lms);
    cmd.args(args);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd.output().map_err(|e| format!("lms exec failed: {e}"))?;
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    if out.status.success() {
        Ok(stdout)
    } else {
        let stderr = String::from_utf8_lossy(&out.stderr);
        Err(format!("lms {:?} failed: {}", args, stderr.trim()))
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

pub(crate) async fn ensure_lmstudio_ready_and_loaded(
    st: &DaemonState,
    base_url: &str,
    model_id: &str,
) -> Result<bool, String> {
    let base = base_url.trim().trim_end_matches('/');
    let origin = origin_from_base_url(base);

    // 1. Check if LM Studio server is already listening
    let mut online = st
        .local_http
        .get(format!("{base}/models"))
        .timeout(Duration::from_millis(600))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);

    // 2. If offline, auto-start LM Studio headless server via `lms server start`
    if !online {
        let Some(lms) = discover_lms_cli() else {
            return Err("LM Studio CLI (`lms.exe`) not found and server is offline on port 1234".into());
        };
        let lms_clone = lms.clone();
        let _ = tokio::task::spawn_blocking(move || run_lms_hidden(&lms_clone, &["server", "start"]))
            .await;
        for _ in 0..20 {
            tokio::time::sleep(Duration::from_millis(300)).await;
            if st
                .local_http
                .get(format!("{base}/models"))
                .timeout(Duration::from_millis(500))
                .send()
                .await
                .map(|r| r.status().is_success())
                .unwrap_or(false)
            {
                online = true;
                break;
            }
        }
    }

    if !online {
        return Err("LM Studio server did not respond on 127.0.0.1:1234 after `lms server start`".into());
    }

    // 3. Check if requested model is already loaded in VRAM via `/api/v0/models`
    let mut is_loaded = false;
    if let Ok(resp) = st
        .local_http
        .get(format!("{origin}/api/v0/models"))
        .timeout(Duration::from_millis(700))
        .send()
        .await
    {
        if resp.status().is_success() {
            if let Ok(val) = resp.json::<Value>().await {
                if let Some(arr) = val["data"].as_array() {
                    is_loaded = arr.iter().any(|item| {
                        item["id"].as_str() == Some(model_id)
                            && item["state"].as_str() == Some("loaded")
                    });
                }
            }
        }
    }

    // 4. If not loaded yet, unload any other model first (prevents 8GB VRAM OOM/leaks),
    // then load headlessly with 15-minute idle TTL (`--ttl 900`)
    if !is_loaded && !model_id.trim().is_empty() {
        let Some(lms) = discover_lms_cli() else {
            let msg = format!(
                "Model '{model_id}' is not loaded in LM Studio and `lms.exe` CLI was not found"
            );
            st.log_event(
                "error",
                "lmstudio",
                msg.clone(),
                None,
                Some("Open LM Studio and load the model manually, or install LM Studio CLI (`lms`).".into()),
            );
            return Err(msg);
        };
        let mid = model_id.to_string();
        st.log_event(
            "info",
            "lmstudio",
            format!("Loading '{mid}' into LM Studio GPU memory..."),
            None,
            None,
        );
        let load_res = tokio::task::spawn_blocking(move || {
            // Free previously loaded models so VRAM never stacks/leaks
            let _ = run_lms_hidden(&lms, &["unload", "--all"]);
            run_lms_hidden(&lms, &["load", &mid, "--yes", "--ttl", "900"])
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
        is_loaded = true;
        st.log_event(
            "info",
            "lmstudio",
            format!("LM Studio loaded '{model_id}' (idle auto-unload TTL: 15m)"),
            None,
            None,
        );
    }

    Ok(is_loaded)
}

pub(crate) fn origin_from_base_url(base_url: &str) -> String {
    let trimmed = base_url.trim().trim_end_matches('/');
    trimmed
        .strip_suffix("/v1")
        .unwrap_or(trimmed)
        .trim_end_matches('/')
        .to_string()
}

pub(crate) async fn get_cached_lms_disk_models(st: &DaemonState, force: bool) -> Vec<DiscoveredLocalModel> {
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
    let parsed = match tokio::task::spawn_blocking(move || run_lms_hidden(&lms, &["ls", "--json"])).await {
        Ok(Ok(raw)) => parse_lms_ls_json(&raw),
        Ok(Err(e)) => {
            st.log_event("warn", "lmstudio", "lms ls --json returned an error", Some(e), None);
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
                    if let Some(arr) = val["data"].as_array() {
                        let mut meta_map: HashMap<String, (bool, Option<String>, Option<u64>, String)> =
                            HashMap::new();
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
    let llama_url = st
        .llm_mgr
        .lock()
        .base_url()
        .unwrap_or_else(|| "http://127.0.0.1:8080/v1".into());
    let custom_url_opt = q
        .custom_url
        .filter(|s| !s.trim().is_empty())
        .or_else(|| custom_cred.as_ref().and_then(|c| c.base_url.clone()));

    let disk_models = get_cached_lms_disk_models(&st, q.force.unwrap_or(false)).await;

    let (p_lm, p_ol, p_llama) = tokio::join!(
        probe_local_provider(
            &st.local_http,
            "lmstudio",
            "LM Studio",
            &lm_url,
            lm_cred.as_ref().map(|c| c.api_key.as_str()),
            "LM Studio → Developer → Start Server (default port 1234)",
            &pipe.translation_provider_id,
            &pipe.translation_model,
            Some(&disk_models),
        ),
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
            "llama-server (Built-in)",
            &llama_url,
            None,
            "Launch supervised GGUF llama-server from Local Models",
            &pipe.translation_provider_id,
            &pipe.translation_model,
            None,
        ),
    );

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
        let Some(lms) = discover_lms_cli() else {
            let err = "LM Studio CLI (`lms.exe`) not found — unload the model inside LM Studio.".to_string();
            st.log_event("error", "lmstudio", err.clone(), None, None);
            return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err }))).into_response();
        };
        let target = req.model.clone().filter(|s| !s.trim().is_empty());
        let res = tokio::task::spawn_blocking(move || {
            if let Some(m) = target {
                run_lms_hidden(&lms, &["unload", &m])
            } else {
                run_lms_hidden(&lms, &["unload", "--all"])
            }
        })
        .await
        .unwrap_or_else(|e| Err(e.to_string()));
        return match res {
            Ok(_) => {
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
                st.log_event("error", "lmstudio", "LM Studio unload failed", Some(e.clone()), None);
                (StatusCode::BAD_GATEWAY, Json(json!({ "ok": false, "error": e }))).into_response()
            }
        };
    }
    if req.provider_id == "local-gguf" {
        let stopped = st.llm_mgr.lock().stop();
        st.log_event("info", "llama-server", "Stopped local llama-server to free VRAM", None, None);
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
        return (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": "model_id required" })))
            .into_response();
    }
    // Integrity Gate — reject incomplete/partial downloads before touching ggml
    let verified_list = live_pro::verify_asr_models(&st.data_dir);
    if let Some(entry) = verified_list.iter().find(|m| m.id == model_id) {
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
    let res = tokio::task::spawn_blocking(move || eng.load_model(&ddir, &mid))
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
                Some(format!("Backend: {} · VAD: {}", status.backend, status.vad_loaded)),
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
                Some("Ensure the GGUF model is verified on disk or imported via Add model file...".into()),
            );
            (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": err }))).into_response()
        }
    }
}

#[derive(Deserialize, Default)]
pub(crate) struct AsrUnloadReq {
    #[allow(dead_code)]
    pub(crate) model_id: Option<String>,
}

pub(crate) async fn api_asr_unload(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    _body: Option<Json<AsrUnloadReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let unloaded = st.transcribe.unload();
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
    let base_url = req
        .base_url
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| default_base_url(&pid).to_string());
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
    if pid == "lmstudio" && req.auto_load.unwrap_or(true) {
        match ensure_lmstudio_ready_and_loaded(&st, &base_url, &model).await {
            Ok(loaded) => loaded_now = loaded,
            Err(e) => lm_warning = Some(e),
        }
    }

    let _ = st.vault.set_provider(&ProviderCredential {
        provider_id: pid.clone(),
        api_key: key,
        base_url: Some(base_url.clone()),
        default_model: Some(model.clone()),
    });

    let updated_cfg = {
        let mut cfg = st.pipeline_cfg.lock();
        cfg.translation_tier = "local".into();
        cfg.translation_provider_id = pid.clone();
        cfg.translation_model = model.clone();
        cfg.clone()
    };
    *st.last_pipeline_error.lock() = None;
    save_persisted_settings(&st);

    Json(json!({
        "ok": true,
        "provider_id": pid,
        "base_url": base_url,
        "model": model,
        "loaded": loaded_now,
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
    let want_worker = req.start_gpu_worker.unwrap_or(true);
    let want_lm = req.start_lmstudio.unwrap_or(true);
    let mut warnings: Vec<String> = Vec::new();

    // 1. Pure-Rust Native Speech Engine (transcribe.cpp + Silero VAD v6.2 — ZERO Python!)
    let mut worker_health: Option<Value> = None;
    if want_worker {
        let verified_list = live_pro::verify_asr_models(&st.data_dir);
        let chosen_asr = {
            let mut pipe = st.pipeline_cfg.lock();
            pipe.asr_tier = "local".into();
            pipe.asr_provider_id = "transcribe-cpp".into();
            if let Some(am) = req.asr_model.filter(|s| !s.trim().is_empty()) {
                pipe.asr_model = am;
            }
            // Pick best verified GGUF if configured model isn't available yet (e.g. old Python ID like sensevoice-small)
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
                            format!("Auto-selected verified GGUF model '{}' (replacing '{old}')", good.name),
                            None,
                            None,
                        );
                    }
                    pipe.asr_model = good.id.clone();
                }
            }
            pipe.asr_model.clone()
        };

        // Ensure Silero VAD v6.2 GGUF exists (downloads 1.2 MB once if missing)
        if engine_transcribe::resolve_silero_vad_path(&st.data_dir).is_none() {
            let cancel = Arc::new(AtomicBool::new(false));
            let _ = engine_transcribe::download_silero_vad(&st.data_dir, &cancel, |_| {}).await;
        }
        let eng = st.transcribe.clone();
        let ddir = st.data_dir.clone();
        let mid = chosen_asr.clone();
        match tokio::task::spawn_blocking(move || {
            let _ = eng.ensure_vad(&ddir);
            eng.load_model(&ddir, &mid)
        })
        .await
        .unwrap_or_else(|e| Err(format!("ASR thread error: {e}")))
        {
            Ok(status) => {
                let hw = probe_local_hardware();
                worker_health = Some(json!({
                    "ok": true,
                    "engine": "transcribe.cpp (pure Rust)",
                    "gpu_name": status.device_name,
                    "vram_total_mb": hw.vram_total_mb,
                    "vram_free_mb": hw.vram_free_mb,
                    "backend": status.backend,
                    "is_gpu": status.is_gpu,
                    "vad_loaded": status.vad_loaded,
                    "asr_backends": ["transcribe-cpp", "silero-vad-v6.2"],
                    "loaded_models": status.model_id.into_iter().collect::<Vec<_>>(),
                    "load_ms": status.load_ms,
                }));
                st.log_event(
                    "info",
                    "asr",
                    format!("Native Rust engine ready: '{}' ({}ms)", chosen_asr, status.load_ms.unwrap_or(0)),
                    None,
                    None,
                );
            }
            Err(e) => {
                st.log_event("warn", "asr", format!("Could not auto-load '{chosen_asr}'"), Some(e.clone()), Some("Open Speech Model Picker to download or select a verified GGUF model.".into()));
                warnings.push(format!("Speech engine: {e}"));
            }
        }
    }

    // 2. Ensure LM Studio server is running & model is loaded headlessly via `lms`
    let mut lm_online = false;
    let mut lm_model_used = req
        .llm_model
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            let cur = st.pipeline_cfg.lock().translation_model.clone();
            if cur.is_empty() || cur == "deepseek-flash" {
                String::new()
            } else {
                cur
            }
        });

    if want_lm {
        let lm_base = st
            .vault
            .get_provider("lmstudio")
            .ok()
            .flatten()
            .and_then(|c| c.base_url)
            .unwrap_or_else(|| "http://127.0.0.1:1234/v1".into());

        // If no model specified yet, pick the first downloaded LLM from `lms ls --json`
        if lm_model_used.is_empty() {
            if let Some(lms) = discover_lms_cli() {
                if let Ok(Ok(raw)) =
                    tokio::task::spawn_blocking(move || run_lms_hidden(&lms, &["ls", "--json"]))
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
                lm_online = true;
                let _ = st.vault.set_provider(&ProviderCredential {
                    provider_id: "lmstudio".into(),
                    api_key: "lm-studio".into(),
                    base_url: Some(lm_base),
                    default_model: (!lm_model_used.is_empty()).then(|| lm_model_used.clone()),
                });
                let mut pipe = st.pipeline_cfg.lock();
                pipe.translation_tier = "local".into();
                pipe.translation_provider_id = "lmstudio".into();
                if !lm_model_used.is_empty() {
                    pipe.translation_model = lm_model_used.clone();
                }
            }
            Err(e) => warnings.push(format!("LM Studio: {e}")),
        }
    }

    *st.last_pipeline_error.lock() = None;
    save_persisted_settings(&st);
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

#[derive(Deserialize)]
pub(crate) struct InstallRuntimeReq {
    pub(crate) runtime: String, // "htdemucs-weights" | "llama-server" | "musetalk-weights"
}

pub(crate) async fn api_models_install_runtime(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<InstallRuntimeReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match req.runtime.as_str() {
        "llama-server" => {
            // Query official GitHub ggml-org/llama.cpp latest release for Windows Vulkan x64 zip
            let st_c = st.clone();
            tokio::spawn(async move {
                let _ = st_c.download_tx.send(DownloadProgress {
                    model_id: "llama-server".into(),
                    stage: "downloading".into(),
                    bytes_done: 0,
                    bytes_total: 100,
                    percent: 5.0,
                    message: "Fetching latest ggml-org/llama.cpp Windows Vulkan release...".into(),
                });
                let rel_url = "https://api.github.com/repos/ggml-org/llama.cpp/releases/latest";
                let asset_url = match st_c.http.get(rel_url).send().await {
                    Ok(r) if r.status().is_success() => r
                        .json::<Value>()
                        .await
                        .ok()
                        .and_then(|v| {
                            v["assets"].as_array().and_then(|arr| {
                                arr.iter().find_map(|a| {
                                    let name = a["name"].as_str()?;
                                    if name.contains("win-vulkan-x64") && name.ends_with(".zip") {
                                        let url = a["browser_download_url"].as_str()?;
                                        // GitHub publishes asset digests as
                                        // "sha256:<hex>"; require it so the
                                        // executable zip is hash-verified
                                        // before extraction. No digest, no
                                        // download.
                                        let digest = a["digest"]
                                            .as_str()?
                                            .strip_prefix("sha256:")?
                                            .to_string();
                                        Some((url.to_string(), digest))
                                    } else {
                                        None
                                    }
                                })
                            })
                        }),
                    _ => None,
                };
                let Some((url, expected_sha256)) = asset_url else {
                    let _ = st_c.download_tx.send(DownloadProgress {
                        model_id: "llama-server".into(),
                        stage: "error".into(),
                        bytes_done: 0,
                        bytes_total: 0,
                        percent: 0.0,
                        message: "Could not resolve llama.cpp GitHub release asset".into(),
                    });
                    return;
                };
                let zip_res = st_c
                    .models
                    .download_verified(
                        "llama-server",
                        &[url],
                        "bin/llama-vulkan-win64.zip",
                        Some(&expected_sha256),
                        None,
                        Some(&st_c.download_tx),
                        None,
                    )
                    .await;
                if let Ok((zip_path, _, _)) = zip_res {
                    let bin_dir = st_c.data_dir.join("bin");
                    let _ = std::fs::create_dir_all(&bin_dir);
                    let extracted = std::process::Command::new("tar")
                        .args([
                            "-xf",
                            &zip_path.to_string_lossy(),
                            "-C",
                            &bin_dir.to_string_lossy(),
                        ])
                        .status();
                    if !matches!(extracted, Ok(st) if st.success()) {
                        let _ = st_c.download_tx.send(DownloadProgress {
                            model_id: "llama-server".into(),
                            stage: "error".into(),
                            bytes_done: 0,
                            bytes_total: 0,
                            percent: 0.0,
                            message: "llama-server zip extraction failed".into(),
                        });
                        return;
                    }
                    let _ = st_c.download_tx.send(DownloadProgress {
                        model_id: "llama-server".into(),
                        stage: "installed".into(),
                        bytes_done: 100,
                        bytes_total: 100,
                        percent: 100.0,
                        message: format!("Extracted llama-server into {}", bin_dir.display()),
                    });
                }
            });
            Json(json!({ "ok": true, "started": "llama-server" })).into_response()
        }
        other => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": format!("Unknown runtime: {other}") })),
        )
            .into_response(),
    }
}
