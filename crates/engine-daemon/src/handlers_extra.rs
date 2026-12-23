//! Split out of `lib.rs` (mechanical move, no logic changes).

use super::*;

pub(crate) async fn api_audio_apps(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let apps = tokio::task::spawn_blocking(engine_native_win::list_active_audio_apps)
        .await
        .unwrap_or_default();
    Json(json!({ "ok": true, "apps": apps })).into_response()
}

pub(crate) async fn api_live_summarize(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<BenchmarkReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let tgt = body
        .and_then(|b| b.0.target_lang)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| st.pipeline_cfg.lock().target_language.clone());
    let lines: Vec<LiveSubtitleLine> = st
        .active_session_entries()
        .into_iter()
        .map(|e| LiveSubtitleLine {
            id: e.id as u64,
            speaker: e.speaker,
            original: e.original,
            translation: e.translation,
            lang: e.lang,
            partial: false,
        })
        .collect();
    Json(live_pro::summarize_live_lines(&st, &lines, &tgt).await).into_response()
}

pub(crate) async fn api_session_entries(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let entries = st.store.lock().get_entries(id).unwrap_or_default();
    Json(json!({ "ok": true, "session_id": id, "entries": entries })).into_response()
}

// ── Live Translate Pro Endpoints (Integrity, Repair, Benchmark, Memory, Worker Restart, Clear/Export) ──

#[derive(Deserialize, Default)]
pub(crate) struct VerifyModelsQuery {
    pub(crate) lang: Option<String>,
}

pub(crate) async fn api_models_verify(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<VerifyModelsQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let data_dir = st.data_dir.clone();
    let models = tokio::task::spawn_blocking(move || live_pro::verify_asr_models(&data_dir))
        .await
        .unwrap_or_default();
    let active_model = st.pipeline_cfg.lock().asr_model.clone();
    let req_lang = q
        .lang
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| st.pipeline_cfg.lock().asr_language.clone());
    let top_choices: Vec<Value> = engine_transcribe::choices_for_language(&req_lang)
        .into_iter()
        .map(|rec| {
            let kind = match rec.recommendation {
                engine_transcribe::RecommendationKind::Recommended => "recommended",
                engine_transcribe::RecommendationKind::Fastest => "fastest",
                engine_transcribe::RecommendationKind::MostAccurate => "most_accurate",
                engine_transcribe::RecommendationKind::Vocabulary => "vocabulary",
            };
            json!({ "id": rec.model.id, "kind": kind })
        })
        .collect();
    Json(json!({
        "ok": true,
        "active_model": active_model,
        "top_choices": top_choices,
        "models": models,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct ModelRepairReq {
    pub(crate) model_id: String,
    pub(crate) action: Option<String>, // "clean" | "download" | "delete"
}

pub(crate) async fn api_models_repair(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<ModelRepairReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let data_dir = st.data_dir.clone();
    let mid = req.model_id.trim().to_string();
    let action = req.action.unwrap_or_else(|| "clean".into());

    if action == "delete" {
        // Cancel any active transfer first (Hex generation/delete safety!)
        if let Some(flag) = st.download_cancels.lock().remove(&mid) {
            flag.store(true, Ordering::SeqCst);
        }
        let d = data_dir.clone();
        let m = mid.clone();
        let freed = tokio::task::spawn_blocking(move || live_pro::delete_asr_model_local(&d, &m))
            .await
            .unwrap_or_else(|e| Err(e.to_string()));
        return match freed {
            Ok(bytes) => {
                st.log_event(
                    "info",
                    "integrity",
                    format!("Deleted local speech model '{mid}' ({:.1} MB freed)", bytes as f64 / (1024.0 * 1024.0)),
                    None,
                    None,
                );
                Json(json!({
                    "ok": true,
                    "freed_bytes": bytes,
                    "models": live_pro::verify_asr_models(&st.data_dir),
                }))
                .into_response()
            }
            Err(e) => (StatusCode::BAD_REQUEST, Json(json!({ "ok": false, "error": e }))).into_response(),
        };
    }

    if action == "download" {
        // Cancel any previous transfer for this model, then start native Rust resumable multi-mirror download!
        if let Some(prev) = st.download_cancels.lock().remove(&mid) {
            prev.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        st.download_cancels.lock().insert(mid.clone(), cancel.clone());
        let st_bg = st.clone();
        let mid_bg = mid.clone();
        tokio::spawn(async move {
            live_pro::download_asr_model_native(st_bg.clone(), mid_bg.clone(), cancel).await;
            st_bg.download_cancels.lock().remove(&mid_bg);
        });
        return Json(json!({
            "ok": true,
            "downloading": true,
            "model_id": mid,
        }))
        .into_response();
    }

    let clean_res = {
        let d = data_dir.clone();
        let m = mid.clone();
        tokio::task::spawn_blocking(move || live_pro::clean_incomplete_asr_model(&d, &m))
            .await
            .unwrap_or_else(|e| Err(e.to_string()))
    };

    let (removed, freed_bytes) = match clean_res {
        Ok(pair) => pair,
        Err(e) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({ "ok": false, "error": e })),
            )
                .into_response();
        }
    };

    if removed > 0 {
        st.log_event(
            "info",
            "integrity",
            format!(
                "Cleaned {removed} incomplete file(s) for '{mid}' (freed {:.1} MB)",
                freed_bytes as f64 / (1024.0 * 1024.0)
            ),
            None,
            None,
        );
    }

    let updated = live_pro::verify_asr_models(&st.data_dir);
    Json(json!({
        "ok": true,
        "removed": removed,
        "freed_bytes": freed_bytes,
        "models": updated,
    }))
    .into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct BenchmarkReq {
    pub(crate) target_lang: Option<String>,
}

pub(crate) async fn api_translate_benchmark(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<BenchmarkReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let tgt = body
        .and_then(|b| b.0.target_lang)
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| st.pipeline_cfg.lock().target_language.clone());
    let report = live_pro::run_translation_benchmark(&st, &tgt).await;
    Json(report).into_response()
}

pub(crate) async fn api_system_memory(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(live_pro::collect_memory_snapshot(&st).await).into_response()
}

pub(crate) async fn api_system_prereqs(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let ddir = st.data_dir.clone();
    let res = tokio::task::spawn_blocking(move || live_pro::detect_system_prereqs(&ddir))
        .await
        .unwrap_or_else(|_| json!({ "ok": false }));
    Json(res).into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct InstallVulkanReq {
    pub(crate) action: Option<String>, // "download" | "launch" | "winget" | "open_url"
}

pub(crate) async fn api_system_install_vulkan(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<InstallVulkanReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let action = body
        .and_then(|b| b.0.action)
        .unwrap_or_else(|| "download".into());

    match action.as_str() {
        "open_url" => {
            #[cfg(windows)]
            let _ = std::process::Command::new("cmd")
                .args(["/c", "start", "", live_pro::VULKAN_SDK_OFFICIAL_PAGE])
                .spawn();
            Json(json!({ "ok": true, "opened": live_pro::VULKAN_SDK_OFFICIAL_PAGE })).into_response()
        }
        "winget" => {
            #[cfg(windows)]
            let launched = std::process::Command::new("cmd")
                .args([
                    "/c",
                    "start",
                    "Vulkan SDK Setup",
                    "powershell",
                    "-NoExit",
                    "-Command",
                    "winget install --id KhronosGroup.VulkanSDK --accept-package-agreements --accept-source-agreements",
                ])
                .spawn()
                .is_ok();
            #[cfg(not(windows))]
            let launched = false;
            Json(json!({ "ok": launched, "mode": "winget" })).into_response()
        }
        "launch" => {
            let installer = live_pro::vulkan_installer_path(&st.data_dir);
            if !installer.is_file() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": "Installer not downloaded yet. Click Download Vulkan SDK first." })),
                )
                    .into_response();
            }
            #[cfg(windows)]
            let launched = std::process::Command::new("cmd")
                .args(["/c", "start", "", &installer.to_string_lossy()])
                .spawn()
                .is_ok();
            #[cfg(not(windows))]
            let launched = false;
            Json(json!({ "ok": launched, "launched": installer.to_string_lossy() })).into_response()
        }
        _ => {
            if let Some(prev) = st.download_cancels.lock().remove("vulkan-sdk") {
                prev.store(true, Ordering::SeqCst);
            }
            let cancel = Arc::new(AtomicBool::new(false));
            st.download_cancels
                .lock()
                .insert("vulkan-sdk".into(), cancel.clone());
            let st_bg = st.clone();
            tokio::spawn(async move {
                live_pro::download_vulkan_sdk_native(st_bg.clone(), cancel).await;
                st_bg.download_cancels.lock().remove("vulkan-sdk");
            });
            Json(json!({ "ok": true, "downloading": true, "model_id": "vulkan-sdk" })).into_response()
        }
    }
}

pub(crate) async fn api_models_found(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let found = tokio::task::spawn_blocking(engine_transcribe::scan_found_models)
        .await
        .unwrap_or_default();
    Json(json!({ "ok": true, "found": found })).into_response()
}

#[derive(Deserialize, Default)]
pub(crate) struct AddModelFileReq {
    pub(crate) path: Option<String>,
}

pub(crate) async fn api_models_add_file(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    body: Option<Json<AddModelFileReq>>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let chosen_path = match body.and_then(|b| b.0.path).filter(|s| !s.trim().is_empty()) {
        Some(p) => p,
        None => {
            match tokio::task::spawn_blocking(engine_native_win::pick_gguf_file_interactive)
                .await
                .unwrap_or_else(|e| Err(engine_native_win::NativeError::Os(e.to_string())))
            {
                Ok(Some(p)) => p,
                Ok(None) => return Json(json!({ "ok": true, "cancelled": true })).into_response(),
                Err(e) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(json!({ "ok": false, "error": e.to_string() })),
                    )
                        .into_response();
                }
            }
        }
    };
    let ddir = st.data_dir.clone();
    let pbuf = PathBuf::from(&chosen_path);
    match tokio::task::spawn_blocking(move || engine_transcribe::import_custom_model_file(&ddir, &pbuf))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(manifest) => {
            st.log_event(
                "info",
                "models",
                format!("Imported custom GGUF model '{}' ({})", manifest.name, manifest.architecture),
                Some(manifest.local_path.clone()),
                None,
            );
            Json(json!({
                "ok": true,
                "model": manifest,
                "models": live_pro::verify_asr_models(&st.data_dir),
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_models_delete_custom(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let ddir = st.data_dir.clone();
    let id_c = id.clone();
    match tokio::task::spawn_blocking(move || engine_transcribe::delete_custom_model(&ddir, &id_c))
        .await
        .unwrap_or_else(|e| Err(e.to_string()))
    {
        Ok(freed) => Json(json!({
            "ok": true,
            "freed_bytes": freed,
            "models": live_pro::verify_asr_models(&st.data_dir),
        }))
        .into_response(),
        Err(err) => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_worker_restart(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    st.log_event(
        "info",
        "asr",
        "Reloading native Rust transcribe.cpp engine & clearing translation cache...",
        None,
        None,
    );
    st.translation_cache.lock().clear();
    let prev = st.transcribe.unload();
    let target = prev.or_else(|| {
        let m = st.pipeline_cfg.lock().asr_model.clone();
        (!m.is_empty()).then_some(m)
    });
    let mut reloaded = None;
    if let Some(mid) = target {
        let eng = st.transcribe.clone();
        let ddir = st.data_dir.clone();
        if let Ok(Ok(status)) =
            tokio::task::spawn_blocking(move || eng.load_model(&ddir, &mid)).await
        {
            reloaded = Some(status);
        }
    }
    Json(json!({
        "ok": true,
        "endpoint_url": "in-process://transcribe.cpp",
        "health": reloaded,
    }))
    .into_response()
}
