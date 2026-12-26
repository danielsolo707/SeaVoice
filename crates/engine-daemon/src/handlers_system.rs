//! Split out of `lib.rs` (mechanical move, no logic changes).

use super::*;

#[derive(Deserialize)]
pub(crate) struct DuckReq {
    pub(crate) duck: bool,
}

pub(crate) async fn api_audio_duck(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<DuckReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let duck = req.duck;
    let res = tokio::task::spawn_blocking(move || set_system_audio_ducking(duck))
        .await
        .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())));
    match res {
        Ok(()) => Json(json!({ "ok": true, "ducking": duck })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_autostart_get(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let enabled = tokio::task::spawn_blocking(get_autostart_enabled)
        .await
        .unwrap_or(false);
    Json(json!({ "ok": true, "enabled": enabled })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct AutostartSetReq {
    pub(crate) enabled: bool,
}

pub(crate) async fn api_autostart_set(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AutostartSetReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("SeaVoice.exe"));
    let enable = req.enabled;
    let res = tokio::task::spawn_blocking(move || set_autostart_enabled(enable, &exe))
        .await
        .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())));
    match res {
        Ok(v) => Json(json!({ "ok": true, "enabled": v })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_llm_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let llama_path = discover_llama_server(&st.data_dir);
    let installed_models = list_installed_local_gguf_llms(&st);
    let mut mgr = st.llm_mgr.lock();
    let running = mgr.is_running();
    let base_url = mgr.base_url();
    Json(json!({
        "ok": true,
        "running": running,
        "port": mgr.port(),
        "base_url": base_url,
        "model_id": mgr.model_id,
        "ngl": mgr.active_ngl,
        "device": mgr.active_device,
        "fallback_reason": mgr.fallback_reason,
        "llama_server_found": llama_path.is_some(),
        "llama_server_path": llama_path.map(|p| p.to_string_lossy().into_owned()),
        "installed_models": installed_models,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct LlmStartReq {
    pub(crate) model_id: String,
    pub(crate) gguf_path: Option<String>,
    #[serde(default)]
    pub(crate) activate: Option<bool>,
}

pub(crate) async fn api_llm_start(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<LlmStartReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let activate = req.activate.unwrap_or(true);
    let explicit_path = req.gguf_path.filter(|s| !s.trim().is_empty());

    let started = if let Some(p_str) = explicit_path {
        let _op_guard = st.llm_op_lock.lock().await;
        let path = PathBuf::from(p_str);
        let device_mode = st.pipeline_cfg.lock().compute_device_mode.clone();
        let hw = st
            .hardware_cache
            .lock()
            .as_ref()
            .map(|(_, h)| h.clone())
            .unwrap_or_else(probe_local_hardware);
        let data_dir = st.data_dir.clone();
        let model_id = req.model_id.clone();
        let res = tokio::task::spawn_blocking(move || {
            let mut tmp_mgr = LocalLlmServerManager::default();
            let port = tmp_mgr.start_with_mode(
                &data_dir,
                &model_id,
                &path,
                &device_mode,
                hw.has_vulkan,
                hw.vram_free_mb,
            )?;
            Ok::<(LocalLlmServerManager, u16), String>((tmp_mgr, port))
        })
        .await
        .unwrap_or_else(|e| Err(format!("llama-server start task failed: {e}")));
        match res {
            Ok((new_mgr, port)) => {
                let dev = new_mgr.active_device.clone();
                let fb = new_mgr.fallback_reason.clone();
                {
                    let mut guard = st.llm_mgr.lock();
                    guard.stop();
                    *guard = new_mgr;
                }
                Ok((format!("http://127.0.0.1:{port}/v1"), req.model_id.clone(), dev, fb))
            }
            Err(e) => Err(e),
        }
    } else {
        ensure_local_gguf_ready_and_loaded(&st, &req.model_id).await
    };

    match started {
        Ok((base_url, resolved_id, device, fallback_reason)) => {
            let (port, ngl) = {
                let mgr = st.llm_mgr.lock();
                (mgr.port(), mgr.active_ngl)
            };
            let mut updated_cfg = None;
            if activate {
                let _ = st.vault.set_provider(&ProviderCredential {
                    provider_id: "local-gguf".into(),
                    api_key: "local".into(),
                    base_url: None,
                    default_model: Some(resolved_id.clone()),
                });
                let (prev_key, prev_tier, cfg_snap) = {
                    let mut cfg = st.pipeline_cfg.lock();
                    let prev_key = crate::pipeline::route_key_of(
                        &cfg.translation_provider_id,
                        &cfg.translation_model,
                        cfg.translation_variant.as_deref(),
                    );
                    let prev_tier = cfg.translation_tier.clone();
                    cfg.translation_tier = "local".into();
                    cfg.translation_provider_id = "local-gguf".into();
                    cfg.translation_model = resolved_id.clone();
                    cfg.translation_variant = None;
                    cfg.fallback_chain = crate::pipeline::normalize_fallback_chain(&cfg);
                    cfg.fallback_provider_id =
                        cfg.fallback_chain.first().map(|h| h.provider_id.clone());
                    cfg.fallback_model = cfg.fallback_chain.first().map(|h| h.model.clone());
                    (prev_key, prev_tier, cfg.clone())
                };
                *st.last_pipeline_error.lock() = None;
                save_persisted_settings(&st);
                let new_key = crate::pipeline::route_key_of("local-gguf", &resolved_id, None);
                st.record_route_success(&new_key);
                if prev_key != new_key || prev_tier != "local" {
                    st.bump_config_gen();
                    st.emit_provider_event(
                        "route.config_switched",
                        json!({
                            "provider_id": "local-gguf",
                            "model": resolved_id,
                            "variant": Value::Null,
                        }),
                    );
                }
                crate::pipeline::reconcile_pending_translations(st.clone());
                updated_cfg = Some(cfg_snap);
            }
            Json(json!({
                "ok": true,
                "ready": true,
                "model_id": resolved_id,
                "port": port,
                "ngl": ngl,
                "device": device,
                "fallback_reason": fallback_reason,
                "base_url": base_url,
                "activated": activate,
                "config": updated_cfg,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_llm_stop(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let stopped = st.llm_mgr.lock().stop();
    Json(json!({ "ok": true, "stopped": stopped })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct MediaFileQuery {
    pub(crate) path: String,
}

/// True HTTP 206 Partial Content (`Range: bytes=start-end`) media streaming for fast seeking on multi-GB MP4/WAV files.
pub(crate) async fn api_media_file(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<MediaFileQuery>,
) -> impl IntoResponse {
    use tokio::io::{AsyncReadExt, AsyncSeekExt};

    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    // Only files inside the SeaVoice data dir may be streamed. The path
    // used to be arbitrary, so any local media file could be exfiltrated
    // chunk by chunk through this endpoint.
    let Ok(data_root) = std::fs::canonicalize(&st.data_dir) else {
        return StatusCode::FORBIDDEN.into_response();
    };
    let Ok(p) = std::fs::canonicalize(PathBuf::from(&q.path)) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    if !p.starts_with(&data_root) {
        return StatusCode::FORBIDDEN.into_response();
    }
    let ext = p
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mime = match ext.as_str() {
        "mp4" | "m4v" => "video/mp4",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        _ => return StatusCode::FORBIDDEN.into_response(),
    };
    let Ok(mut file) = tokio::fs::File::open(&p).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let Ok(meta) = file.metadata().await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let total = meta.len();
    if total == 0 {
        return ([(header::CONTENT_TYPE, mime)], Vec::<u8>::new()).into_response();
    }

    const MAX_CHUNK: u64 = 4 * 1024 * 1024; // 4 MB cap per Range request keeps RAM tiny even on 4GB videos
    if let Some(range_hdr) = headers.get(header::RANGE).and_then(|v| v.to_str().ok()) {
        if let Some(spec) = range_hdr.strip_prefix("bytes=") {
            let mut parts = spec.split('-');
            let start = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(0)
                .min(total - 1);
            let req_end = parts
                .next()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or_else(|| (start + MAX_CHUNK - 1).min(total - 1));
            let end = req_end.min(total - 1).min(start + MAX_CHUNK - 1);
            let len = (end - start + 1) as usize;
            if file.seek(std::io::SeekFrom::Start(start)).await.is_ok() {
                let mut buf = vec![0u8; len];
                if file.read_exact(&mut buf).await.is_ok() {
                    return (
                        StatusCode::PARTIAL_CONTENT,
                        [
                            (header::CONTENT_TYPE, mime.to_string()),
                            (header::ACCEPT_RANGES, "bytes".to_string()),
                            (header::CONTENT_LENGTH, len.to_string()),
                            (
                                header::CONTENT_RANGE,
                                format!("bytes {start}-{end}/{total}"),
                            ),
                        ],
                        buf,
                    )
                        .into_response();
                }
            }
        }
    }

    // Initial non-range request: cap read to 4 MB or full file if smaller, advertising Accept-Ranges: bytes
    let read_len = total.min(MAX_CHUNK) as usize;
    let mut buf = vec![0u8; read_len];
    if file.read_exact(&mut buf).await.is_ok() {
        let status = if (read_len as u64) < total {
            StatusCode::PARTIAL_CONTENT
        } else {
            StatusCode::OK
        };
        return (
            status,
            [
                (header::CONTENT_TYPE, mime.to_string()),
                (header::ACCEPT_RANGES, "bytes".to_string()),
                (header::CONTENT_LENGTH, read_len.to_string()),
                (
                    header::CONTENT_RANGE,
                    format!("bytes 0-{}/{total}", read_len.saturating_sub(1)),
                ),
            ],
            buf,
        )
            .into_response();
    }
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}

pub(crate) async fn api_system_pick_file(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let res = tokio::task::spawn_blocking(pick_media_file_interactive)
        .await
        .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())));
    match res {
        Ok(Some(path)) => Json(json!({ "ok": true, "picked": true, "path": path })).into_response(),
        Ok(None) => Json(json!({ "ok": true, "picked": false })).into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_pipeline_diagnostics(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let cfg = st.pipeline_cfg.lock().clone();
    let mut connected = st.vault.list_connected_ids().unwrap_or_default();
    for id in st.vault_v2.connected_provider_ids() {
        if !connected.contains(&id) {
            connected.push(id);
        }
    }
    let eng_status = st.transcribe.status();
    let local_worker = eng_status.loaded || cfg.asr_tier == "local";
    let llm_running = st.llm_mgr.lock().is_running();
    let last_err = st.last_pipeline_error.lock().clone();

    let has_prov_auth = |pid: &str| {
        let canon = engine_providers::canonical_provider_alias(pid);
        if connected
            .iter()
            .any(|id| engine_providers::canonical_provider_alias(id) == canon)
        {
            return true;
        }
        if cfg.privacy_mode {
            return false;
        }
        st.catalog
            .get_provider(&canon)
            .is_some_and(|p| !engine_providers::detected_env_names(&p.env).is_empty())
    };
    let asr_ready = if cfg.asr_tier == "local" {
        eng_status.loaded
    } else if cfg.asr_tier == "cloud-gpu" {
        true
    } else {
        has_prov_auth(&cfg.asr_provider_id)
    };
    let mt_ready = if cfg.translation_provider_id == "local-gguf" {
        llm_running || !list_installed_local_gguf_llms(&st).is_empty()
    } else if matches!(cfg.translation_provider_id.as_str(), "lmstudio" | "ollama")
        || st
            .vault_v2
            .get_custom_provider(&cfg.translation_provider_id)
            .is_some()
    {
        true
    } else {
        has_prov_auth(&cfg.translation_provider_id)
    };

    let hint = if !asr_ready && !mt_ready {
        format!(
            "Connect '{}' + '{}' in Cloud APIs Vault, or switch to Local Native Engine (transcribe.cpp + LM Studio/Ollama).",
            cfg.asr_provider_id, cfg.translation_provider_id
        )
    } else if !asr_ready {
        format!(
            "ASR '{}' needs a saved API key (or env var) in Cloud APIs Vault, or switch to Local Native Engine.",
            cfg.asr_provider_id
        )
    } else if !mt_ready {
        format!(
            "Translator '{}' needs a saved API key (or env var) in Cloud APIs Vault, or launch a local server.",
            cfg.translation_provider_id
        )
    } else {
        String::new()
    };

    let primary_fail_streak = st
        .route_health_get(&crate::pipeline::route_key_of(
            &cfg.translation_provider_id,
            &cfg.translation_model,
            cfg.translation_variant.as_deref(),
        ))
        .fail_streak;
    let last_promotion = st.last_promotion.lock().clone();
    let promotion_history: Vec<_> = st.promotion_history.lock().iter().cloned().collect();
    let route_health: Vec<Value> = st
        .route_health
        .lock()
        .iter()
        .map(|(key, h)| {
            let mut parts = key.splitn(3, '|');
            json!({
                "key": key,
                "provider_id": parts.next().unwrap_or(""),
                "model": parts.next().unwrap_or(""),
                "variant": parts.next().unwrap_or(""),
                "fail_streak": h.fail_streak,
                "cooldown_until": h.cooldown_until,
                "cooldown_kind": h.cooldown_kind,
                "last_error": h.last_error,
                "last_failure_ts": h.last_failure_ts,
                "last_success_ts": h.last_success_ts,
            })
        })
        .collect();

    Json(json!({
        "ok": true,
        "asr_ready": asr_ready,
        "asr_loaded": eng_status.loaded,
        "asr_model": eng_status.model_id,
        "asr_inferring": eng_status.inferring,
        "bootstrap_in_progress": st.bootstrap_in_progress.load(Ordering::Relaxed),
        "translation_ready": mt_ready,
        "local_worker_running": local_worker,
        "llm_running": llm_running,
        "connected_providers": connected,
        "last_error": last_err,
        "hint": hint,
        "last_asr_elapsed_ms": st.last_asr_elapsed_ms.load(Ordering::Relaxed),
        "last_translate_ms": st.last_translate_ms.load(Ordering::Relaxed),
        "last_translate_ttft_ms": st.last_translate_ttft_ms.load(Ordering::Relaxed),
        "translate_cache_hits": st.translate_cache_hits.load(Ordering::Relaxed),
        "translate_cache_misses": st.translate_cache_misses.load(Ordering::Relaxed),
        "panic_count": st.watchdog.panic_count.load(Ordering::Relaxed),
        "stall_count": st.watchdog.stall_count.load(Ordering::Relaxed),
        "recovery_count": st.watchdog.recovery_count.load(Ordering::Relaxed),
        "unclean_exit_detected": st.watchdog.unclean_exit_detected.load(Ordering::Relaxed),
        "config_gen": st.config_gen(),
        "promote_after_failures": cfg.promote_after_failures,
        "primary_fail_streak": primary_fail_streak,
        "promotions_count": st.promotions_count.load(Ordering::Relaxed),
        "last_promotion": last_promotion,
        "promotion_history": promotion_history,
        "live_pending_count": st.live_pending.lock().len(),
        "queue_depth": st.live_queue_depth.load(Ordering::Relaxed),
        "cooldown_skips": st.cooldown_skips.load(Ordering::Relaxed),
        "failover_hops": st.failover_hops.load(Ordering::Relaxed),
        "route_health": route_health,
    }))
    .into_response()
}

pub(crate) async fn api_overlay_prefs_get(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(st.overlay_prefs.lock().clone()).into_response()
}

pub(crate) async fn api_overlay_prefs_set(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(prefs): Json<OverlayPrefs>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let clean = sanitize_overlay_prefs(prefs);
    *st.overlay_prefs.lock() = clean.clone();
    save_persisted_settings(&st);
    Json(json!({ "ok": true, "prefs": clean })).into_response()
}
