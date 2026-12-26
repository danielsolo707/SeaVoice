//! Split out of `lib.rs` (mechanical move, no logic changes).

use super::*;

pub(crate) const OBS_HTML: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>SeaVoice OBS Subtitles & Companion</title>
<style>
  html, body { margin: 0; padding: 0; background: transparent; overflow: hidden;
    font-family: "Vazirmatn", "Segoe UI", system-ui, sans-serif; }
  #bar { position: fixed; top: 10px; right: 12px; opacity: 0.16; transition: opacity 150ms ease; z-index: 10; }
  body:hover #bar, #bar:focus-within { opacity: 0.96; }
  #lang { border-radius: 10px; padding: 4px 8px; border: 1px solid rgba(174,233,224,0.45);
    background: rgba(23,21,18,0.8); color: #f8fafc; font-size: 12px; }
  #subs { position: fixed; inset: auto 24px 24px 24px; display: flex; flex-direction: column; gap: 8px; }
  .line { padding: 10px 16px; border-radius: 14px; background: rgba(23,21,18,0.74);
    border: 1px solid rgba(174,233,224,0.38); color: #f8fafc; text-shadow: 0 2px 6px rgba(0,0,0,0.65); }
  .orig { font-size: 16px; opacity: 0.86; unicode-bidi: plaintext; }
  .trans { font-size: 24px; font-weight: 700; color: #d7f8f2; unicode-bidi: plaintext; margin-top: 3px; }
</style>
</head>
<body>
<div id="bar">
  <select id="lang" aria-label="Subtitle Language">
    <option value="">Host Language</option>
    <option value="en">English</option>
    <option value="fa">فارسی</option>
    <option value="zh">中文</option>
    <option value="ja">日本語</option>
    <option value="ko">한국어</option>
    <option value="de">Deutsch</option>
    <option value="fr">Français</option>
    <option value="es">Español</option>
    <option value="ar">العربية</option>
    <option value="ru">Русский</option>
  </select>
</div>
<div id="subs"></div>
<script>
const root = document.getElementById("subs");
const langSel = document.getElementById("lang");
const params = new URLSearchParams(window.location.search);
const roomToken = params.get("token") || "";
const tokQ = roomToken ? `?token=${encodeURIComponent(roomToken)}` : "";
if (params.get("obs") === "1") document.getElementById("bar").style.display = "none";
let targetLang = params.get("lang") || "";
if (targetLang) langSel.value = targetLang;
const items = [];
const trCache = new Map();
function esc(s){ return String(s||"").replace(/[&<>"']/g, c=>({"&":"&amp;","<":"&lt;",">":"&gt;",'"':"&quot;","'":"&#39;"}[c])); }
function displayTr(it){
  if (!targetLang || it.partial) return it.translation;
  const k = it.id + ":" + targetLang;
  return trCache.get(k) || it.translation;
}
const spkColors = ['#7dd3c7','#7fb3f5','#f4c37b','#f2998e','#6ccbc2','#c99ae2','#8fd19e','#9aa5b1'];
function spkStyle(sp){
  const m = /^spk:(\d+)$/i.exec(String(sp||""));
  if (!m) return "";
  const c = spkColors[(Number(m[1])-1) % spkColors.length];
  return ` style="border-inline-start:3px solid ${c}"`;
}
function render() {
  root.innerHTML = items.slice(-3).map(it =>
    `<div class="line"${spkStyle(it.speaker)}><div class="orig" dir="auto">${esc(it.original)}</div><div class="trans" dir="auto">${esc(displayTr(it))}</div></div>`
  ).join("");
}
function maybeTranslate(it){
  if (!targetLang || !it || it.partial || !it.id) return;
  const k = it.id + ":" + targetLang;
  if (trCache.has(k)) return;
  fetch(`/api/room/translate?id=${encodeURIComponent(it.id)}&lang=${encodeURIComponent(targetLang)}&token=${encodeURIComponent(roomToken)}`)
    .then(r => r.ok ? r.json() : null)
    .then(d => { if (d && d.ok && d.translation) { trCache.set(k, d.translation); render(); } })
    .catch(() => {});
}
langSel.addEventListener("change", () => {
  targetLang = langSel.value;
  items.slice(-3).forEach(maybeTranslate);
  render();
});
fetch("/api/state" + tokQ).then(r => r.ok ? r.json() : null).then(d => {
  if (!d) return;
  items.push(...(d.lines || []));
  items.slice(-3).forEach(maybeTranslate);
  render();
}).catch(() => {});
const es = new EventSource("/api/events" + tokQ);
es.onmessage = (e) => {
  let it;
  try { it = JSON.parse(e.data); } catch { return; }
  if (it.id === 0 && it.lang === "clear") { items.length = 0; trCache.clear(); render(); return; }
  const idx = items.findIndex(x => x.id === it.id);
  if (idx >= 0) items[idx] = it; else items.push(it);
  maybeTranslate(it);
  render();
};
</script>
</body>
</html>"#;

pub(crate) fn check_host(headers: &HeaderMap, allow_lan: bool) -> Result<(), StatusCode> {
    let host = headers.get(header::HOST).and_then(|v| v.to_str().ok());
    if host_allowed(host, allow_lan) {
        Ok(())
    } else {
        Err(StatusCode::FORBIDDEN)
    }
}

pub(crate) async fn obs_page(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Html(OBS_HTML).into_response()
}

pub(crate) async fn api_health(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(json!({ "ok": true, "service": "seavoice-daemon", "version": env!("CARGO_PKG_VERSION") }))
        .into_response()
}

pub(crate) async fn api_hardware(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if let Some((at, cached)) = st.hardware_cache.lock().clone() {
        if at.elapsed() < Duration::from_secs(30) {
            return Json(cached).into_response();
        }
    }
    let hw = tokio::task::spawn_blocking(probe_local_hardware)
        .await
        .unwrap_or_else(|_| probe_local_hardware());
    *st.hardware_cache.lock() = Some((Instant::now(), hw.clone()));
    Json(hw).into_response()
}

pub(crate) async fn api_devices(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if let Some((at, cached)) = st.devices_cache.lock().clone() {
        if at.elapsed() < Duration::from_secs(15) {
            return Json(json!({ "devices": cached })).into_response();
        }
    }
    let devices = tokio::task::spawn_blocking(list_audio_devices)
        .await
        .unwrap_or_default();
    *st.devices_cache.lock() = Some((Instant::now(), devices.clone()));
    Json(json!({ "devices": devices })).into_response()
}

pub(crate) async fn api_active_app(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let rules = st.app_rules.lock().clone();
    Json(get_foreground_window_info(&rules)).into_response()
}

pub(crate) async fn api_qr(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let ip = local_lan_ip();
    let port = *st.port.lock();
    let url = format!("http://{ip}:{port}/?token={}", st.room_token);
    let svg_markup = QrCode::new(url.as_bytes())
        .map(|code| {
            code.render::<svg::Color>()
                .min_dimensions(164, 164)
                .dark_color(svg::Color("#0d5957"))
                .light_color(svg::Color("transparent"))
                .build()
        })
        .unwrap_or_default();
    Json(json!({ "url": url, "svg": svg_markup, "room_token": st.room_token })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct RoomTranslateQuery {
    pub(crate) id: u64,
    pub(crate) lang: String,
    #[serde(default)]
    pub(crate) token: String,
}

/// Multi-language LAN QR companion endpoint with ephemeral room-token guard,
/// strict language allowlist, single-flight coalescing, and O(1) LRU caching.
pub(crate) async fn api_room_translate(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(q): Query<RoomTranslateQuery>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if st.allow_lan && !constant_time_eq(q.token.trim().as_bytes(), st.room_token.as_bytes()) {
        return (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "ok": false, "error": "valid room token required" })),
        )
            .into_response();
    }
    let lang = q.lang.trim().to_ascii_lowercase();
    if !matches!(
        lang.as_str(),
        "en" | "fa" | "zh" | "ja" | "ko" | "de" | "fr" | "es" | "ar" | "ru" | "tr" | "pt" | "it"
    ) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "unsupported target language code" })),
        )
            .into_response();
    }
    // IMPORTANT: release `st.recent` lock BEFORE falling back to SQLite/session lookup.
    // Holding `st.recent.lock()` across `.or_else(|| st.active_session_entries())` causes a
    // self-deadlock on the non-reentrant parking_lot Mutex whenever `active_session_id` is None!
    let line_from_recent = {
        st.recent
            .lock()
            .iter()
            .find(|l| l.id == q.id)
            .cloned()
    };
    let line = if let Some(found) = line_from_recent {
        Some(found)
    } else if !st.pipeline_cfg.lock().privacy_mode {
        let active_sid = st.capture.lock().active_session_id;
        let store = st.store.lock();
        let allowed_sid = active_sid.or_else(|| {
            store
                .list_sessions(1)
                .ok()
                .and_then(|v| v.into_iter().next().map(|s| s.id))
        });
        if let Some(sid) = allowed_sid {
            store
                .get_entry_by_id(q.id as i64)
                .ok()
                .flatten()
                .filter(|e| e.session_id == sid)
                .map(|e| LiveSubtitleLine {
                    id: e.id as u64,
                    speaker: e.speaker,
                    original: e.original,
                    translation: e.translation,
                    lang: e.lang,
                    partial: false,
                })
        } else {
            None
        }
    } else {
        None
    };
    let Some(item) = line else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "subtitle line not found" })),
        )
            .into_response();
    };
    let cache_key = format!("room|{}|{}|{}", item.id, lang, item.original.trim());
    if let Some(hit) = st.translation_cache.lock().get(&cache_key) {
        return Json(
            json!({ "ok": true, "id": item.id, "lang": lang, "translation": hit, "cached": true }),
        )
        .into_response();
    }
    let flight_lock = {
        let mut locks = st.room_locks.lock();
        if locks.len() > 256 {
            locks.clear();
        }
        locks
            .entry(cache_key.clone())
            .or_insert_with(|| Arc::new(tokio::sync::Mutex::new(())))
            .clone()
    };
    let _guard = flight_lock.lock().await;
    if let Some(hit) = st.translation_cache.lock().get(&cache_key) {
        return Json(
            json!({ "ok": true, "id": item.id, "lang": lang, "translation": hit, "cached": true }),
        )
        .into_response();
    }
    let cfg = st.pipeline_cfg.lock().clone();
    let req = TranslateApiReq {
        provider_id: cfg.translation_provider_id,
        model: Some(cfg.translation_model),
        base_url: None,
        api_key: None,
        text: item.original.clone(),
        source_lang: Some(item.lang),
        target_lang: lang.clone(),
        glossary: None,
        publish: Some(false),
        skip_cache: None,
    };
    match execute_translation(&st, &req).await {
        Ok(tr) => {
            st.translation_cache.lock().put(cache_key, tr.clone());
            Json(json!({ "ok": true, "id": item.id, "lang": lang, "translation": tr, "cached": false })).into_response()
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e })),
        )
            .into_response(),
    }
}

// ── Live WASAPI Audio Start / Pause / Resume / Stop / Telemetry ──

#[derive(Deserialize)]
pub(crate) struct LiveStartReq {
    pub(crate) loopback_device: Option<String>,
    pub(crate) mic_device: Option<String>,
    pub(crate) include_mic: Option<bool>,
    pub(crate) include_loopback: Option<bool>,
    pub(crate) energy_threshold: Option<f32>,
    pub(crate) vad_mode: Option<String>,
    pub(crate) mode: Option<String>,
    pub(crate) target_app: Option<String>,
}

fn capture_has_streams(cap: &LiveCaptureHandles) -> bool {
    cap.loopback.is_some() || cap.mic.is_some() || {
        #[cfg(windows)]
        {
            cap.process_loopback.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    }
}

fn set_streams_paused(cap: &LiveCaptureHandles, paused: bool) {
    if let Some(ref lb) = cap.loopback {
        lb.set_paused(paused);
    }
    #[cfg(windows)]
    if let Some(ref pl) = cap.process_loopback {
        pl.set_paused(paused);
    }
    if let Some(ref mic) = cap.mic {
        mic.set_paused(paused);
    }
}

struct TakenCaptureHandles {
    lb: Option<CaptureSession>,
    mic: Option<CaptureSession>,
    #[cfg(windows)]
    pl: Option<engine_native_win::ProcessLoopbackSession>,
}

/// Take active capture handles out of the lock and signal stop immediately (<0.05ms),
/// returning the handles so thread teardown happens OUTSIDE `st.capture.lock()`.
fn take_and_signal_handles(cap: &mut LiveCaptureHandles) -> TakenCaptureHandles {
    let lb = cap.loopback.take();
    if let Some(ref s) = lb {
        s.signal_stop();
    }
    let mic = cap.mic.take();
    if let Some(ref s) = mic {
        s.signal_stop();
    }
    #[cfg(windows)]
    let pl = {
        let p = cap.process_loopback.take();
        if let Some(ref s) = p {
            s.signal_stop();
        }
        p
    };
    TakenCaptureHandles {
        lb,
        mic,
        #[cfg(windows)]
        pl,
    }
}

fn stop_taken_handles_blocking(mut handles: TakenCaptureHandles) {
    if let Some(ref mut old) = handles.lb {
        old.stop();
    }
    #[cfg(windows)]
    if let Some(ref mut old) = handles.pl {
        old.stop();
    }
    if let Some(ref mut old) = handles.mic {
        old.stop();
    }
}

struct OpenedCaptureStreams {
    lb: Option<CaptureSession>,
    mic: Option<CaptureSession>,
    capture_mode: String,
    #[cfg(windows)]
    pl: Option<engine_native_win::ProcessLoopbackSession>,
}

pub(crate) async fn reopen_capture_from_saved(st: &Arc<DaemonState>) -> bool {
    let (lb_dev, mic_dev, include_loopback, include_mic, thresh, vad_mode_str, target_app_clean) = {
        let cap = st.capture.lock();
        (
            cap.last_loopback_device.clone(),
            cap.last_mic_device.clone(),
            cap.last_include_loopback,
            cap.last_include_mic,
            cap.last_energy_threshold,
            cap.last_vad_mode.clone(),
            cap.target_app.clone(),
        )
    };
    let vad_mode = if vad_mode_str == "fixed" {
        MaxSpeechMode::Fixed
    } else {
        MaxSpeechMode::Auto
    };
    let mut warnings = Vec::new();
    let opened = open_capture_streams(
        st,
        lb_dev,
        mic_dev,
        include_loopback,
        include_mic,
        thresh,
        vad_mode,
        target_app_clean,
        &mut warnings,
    )
    .await;
    let ok = opened.lb.is_some() || opened.mic.is_some() || {
        #[cfg(windows)]
        {
            opened.pl.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    };
    let old = {
        let mut cap = st.capture.lock();
        let taken = take_and_signal_handles(&mut cap);
        cap.loopback = opened.lb;
        cap.mic = opened.mic;
        #[cfg(windows)]
        {
            cap.process_loopback = opened.pl;
        }
        cap.paused = false;
        cap.capture_mode = if ok {
            opened.capture_mode
        } else {
            "idle".into()
        };
        taken
    };
    tokio::task::spawn_blocking(move || {
        stop_taken_handles_blocking(old);
    });
    ok
}

async fn open_capture_streams(
    st: &Arc<DaemonState>,
    loopback_device: Option<String>,
    mic_device: Option<String>,
    include_loopback: bool,
    include_mic: bool,
    thresh: f32,
    vad_mode: MaxSpeechMode,
    target_app_clean: Option<String>,
    warnings: &mut Vec<String>,
) -> OpenedCaptureStreams {
    let tel_tx = st.telemetry_tx.clone();
    let seg_tx = st.segment_tx.clone();
    let lb_dev = loopback_device.clone();
    let mic_dev = mic_device.clone();
    let target_c = target_app_clean.clone();

    tokio::task::spawn_blocking(move || {
        let mut capture_mode = if include_loopback {
            "wasapi-loopback".to_string()
        } else if include_mic {
            "mic-only".to_string()
        } else {
            "idle".to_string()
        };
        let mut lb_out: Option<CaptureSession> = None;
        let mut mic_out: Option<CaptureSession> = None;
        let mut local_warnings = Vec::new();

        #[cfg(windows)]
        let mut pl_out: Option<engine_native_win::ProcessLoopbackSession> = None;

        #[cfg(windows)]
        if include_loopback {
            if let Some(ref app_name) = target_c {
                let candidate_pids = engine_native_win::find_audio_app_pids(app_name);
                if candidate_pids.is_empty() {
                    local_warnings.push(format!(
                        "No active audio process found for '{app_name}' — using gated system loopback"
                    ));
                } else {
                    let mut last_pl_err = None;
                    for pid in candidate_pids {
                        let mut seg = engine_audio::SpeechSegmenter::new(
                            SpeakerChannel::Them,
                            thresh,
                            vad_mode,
                        );
                        seg.device_name = format!("{app_name} (PID {pid})");
                        let tel_tx_p = tel_tx.clone();
                        let seg_tx_p = seg_tx.clone();
                        match engine_native_win::ProcessLoopbackSession::start(
                            pid,
                            move |pcm16k| {
                                if pcm16k.is_empty() {
                                    if let Some(captured) = seg.flush_tail() {
                                        let _ = seg_tx_p.send(captured);
                                    }
                                    return;
                                }
                                let (tel, maybe_seg) = seg.push_16k(pcm16k);
                                let _ = tel_tx_p.send(tel);
                                if let Some(captured) = maybe_seg {
                                    let _ = seg_tx_p.send(captured);
                                }
                            },
                        ) {
                            Ok(sess) => {
                                pl_out = Some(sess);
                                capture_mode = "process-loopback".into();
                                last_pl_err = None;
                                break;
                            }
                            Err(e) => {
                                last_pl_err = Some(format!("{e} (PID {pid})"));
                            }
                        }
                    }
                    if let Some(err_msg) = last_pl_err {
                        local_warnings
                            .push(format!("process-loopback fallback ({app_name}): {err_msg}"));
                    }
                }
            }
        }

        let has_pl = {
            #[cfg(windows)]
            {
                pl_out.is_some()
            }
            #[cfg(not(windows))]
            {
                false
            }
        };
        if include_loopback && !has_pl {
            match CaptureSession::start(
                lb_dev,
                SpeakerChannel::Them,
                thresh,
                vad_mode,
                tel_tx.clone(),
                seg_tx.clone(),
            ) {
                Ok(sess) => {
                    lb_out = Some(sess);
                    if target_c.is_some() {
                        capture_mode = "wasapi-gated".into();
                    }
                }
                Err(e) => local_warnings.push(format!("loopback: {e}")),
            }
        }

        if include_mic {
            // Laptop built-in microphone arrays typically run quieter than WASAPI loopback;
            // cap the mic energy threshold at 0.0045 (adaptive noise floor still protects against hiss).
            let mic_thresh = thresh.min(0.0045);
            match CaptureSession::start(
                mic_dev,
                SpeakerChannel::You,
                mic_thresh,
                vad_mode,
                tel_tx,
                seg_tx,
            ) {
                Ok(sess) => {
                    mic_out = Some(sess);
                    if !include_loopback {
                        capture_mode = "mic-only".into();
                    }
                }
                Err(e) => local_warnings.push(format!("mic: {e}")),
            }
        }

        (
            OpenedCaptureStreams {
                lb: lb_out,
                mic: mic_out,
                capture_mode,
                #[cfg(windows)]
                pl: pl_out,
            },
            local_warnings,
        )
    })
    .await
    .map(|(opened, ws)| {
        warnings.extend(ws);
        opened
    })
    .unwrap_or_else(|e| {
        warnings.push(format!("audio open failed: {e}"));
        OpenedCaptureStreams {
            lb: None,
            mic: None,
            capture_mode: "idle".into(),
            #[cfg(windows)]
            pl: None,
        }
    })
}

pub(crate) async fn api_live_start(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<LiveStartReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let thresh = engine_audio::sanitize_energy_threshold(req.energy_threshold.unwrap_or(0.006));
    let vad_mode_str = if req.vad_mode.as_deref() == Some("fixed") {
        "fixed".to_string()
    } else {
        "auto".to_string()
    };
    let vad_mode = if vad_mode_str == "fixed" {
        MaxSpeechMode::Fixed
    } else {
        MaxSpeechMode::Auto
    };
    let target_app_clean = req
        .target_app
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s != "all");
    let include_mic = req.include_mic.unwrap_or(false);
    let include_loopback = req.include_loopback.unwrap_or(true);
    let (include_loopback, include_mic) = if !include_loopback && !include_mic {
        (true, false)
    } else {
        (include_loopback, include_mic)
    };

    // Fast path: if a warm session is already open & paused with matching target/device, resume in <1ms!
    {
        let mut cap = st.capture.lock();
        if capture_has_streams(&cap)
            && cap.target_app == target_app_clean
            && cap.last_loopback_device == req.loopback_device
            && cap.last_mic_device == req.mic_device
            && cap.last_include_loopback == include_loopback
            && cap.last_include_mic == include_mic
        {
            if cap.paused {
                set_streams_paused(&cap, false);
                cap.paused = false;
                let seq = st.live_state_seq.fetch_add(1, Ordering::SeqCst) + 1;
                let sid = cap.active_session_id;
                let cm = cap.capture_mode.clone();
                let lb_active = cap.loopback.is_some() || {
                    #[cfg(windows)]
                    {
                        cap.process_loopback.is_some()
                    }
                    #[cfg(not(windows))]
                    {
                        false
                    }
                };
                let mic_active = cap.mic.is_some();
                let target_app = cap.target_app.clone();
                drop(cap);
                st.watchdog.heartbeat("audio_loopback", "healthy");
                return Json(json!({
                    "running": true,
                    "paused": false,
                    "resumed": true,
                    "loopback_active": lb_active,
                    "capture_mode": cm,
                    "mic_active": mic_active,
                    "session_id": sid,
                    "target_app": target_app,
                    "state_seq": seq,
                    "warnings": [],
                }))
                .into_response();
            }
        }
    }

    // Take & signal any old streams OUTSIDE opening the new ones (never hold `st.capture.lock()` across `join()`!).
    let old_handles = {
        let mut cap = st.capture.lock();
        take_and_signal_handles(&mut cap)
    };
    tokio::task::spawn_blocking(move || {
        stop_taken_handles_blocking(old_handles);
    })
    .await
    .ok();

    let mut warnings = Vec::new();
    let opened = open_capture_streams(
        &st,
        req.loopback_device.clone(),
        req.mic_device.clone(),
        include_loopback,
        include_mic,
        thresh,
        vad_mode,
        target_app_clean.clone(),
        &mut warnings,
    )
    .await;

    let has_proc_loop = {
        #[cfg(windows)]
        {
            opened.pl.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    };
    let running = opened.lb.is_some() || opened.mic.is_some() || has_proc_loop;
    let lb_active = opened.lb.is_some() || has_proc_loop;
    let mic_active = opened.mic.is_some();
    let capture_mode = opened.capture_mode;
    let mode = req.mode.unwrap_or_else(|| "live".into());

    let (sid, seq) = {
        let mut cap = st.capture.lock();
        // Preserve existing session_id if user switched device/app mid-session; create one if none active.
        if running && cap.active_session_id.is_none() {
            if let Ok(new_sid) = st
                .store
                .lock()
                .new_session("Live Session", &mode, unix_now())
            {
                cap.active_session_id = Some(new_sid);
            }
        }
        cap.loopback = opened.lb;
        cap.mic = opened.mic;
        #[cfg(windows)]
        {
            cap.process_loopback = opened.pl;
        }
        cap.paused = false;
        cap.target_app = target_app_clean.clone();
        cap.capture_mode = if running {
            capture_mode.clone()
        } else {
            "idle".into()
        };
        cap.last_loopback_device = req.loopback_device;
        cap.last_mic_device = req.mic_device;
        cap.last_include_loopback = include_loopback;
        cap.last_include_mic = include_mic;
        cap.last_vad_mode = vad_mode_str;
        cap.last_mode = mode;
        cap.last_energy_threshold = thresh;
        let seq = st.live_state_seq.fetch_add(1, Ordering::SeqCst) + 1;
        (cap.active_session_id, seq)
    };
    if lb_active {
        st.watchdog.heartbeat("audio_loopback", "healthy");
    }
    if mic_active {
        st.watchdog.heartbeat("audio_mic", "healthy");
    }
    for w in &warnings {
        st.log_event("warn", "audio", w.clone(), None, None);
    }

    Json(json!({
        "running": running,
        "paused": false,
        "loopback_active": lb_active,
        "capture_mode": capture_mode,
        "mic_active": mic_active,
        "session_id": sid,
        "target_app": target_app_clean,
        "state_seq": seq,
        "warnings": warnings,
    }))
    .into_response()
}

/// Instant (<1ms) Pause: keeps the active translation session, target app, device,
/// warm audio streams, and loaded models alive while halting speech capture & partials.
pub(crate) async fn api_live_pause(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let (has_session, sid, target_app, capture_mode, seq) = {
        let mut cap = st.capture.lock();
        let has_streams = capture_has_streams(&cap);
        if has_streams {
            set_streams_paused(&cap, true);
            cap.paused = true;
        }
        let seq = st.live_state_seq.fetch_add(1, Ordering::SeqCst) + 1;
        (
            has_streams,
            cap.active_session_id,
            cap.target_app.clone(),
            cap.capture_mode.clone(),
            seq,
        )
    };
    finalize_recent_partials(&st);
    if has_session {
        st.watchdog.heartbeat("audio_loopback", "paused");
    }
    Json(json!({
        "ok": true,
        "running": has_session,
        "paused": has_session,
        "session_id": sid,
        "target_app": target_app,
        "capture_mode": capture_mode,
        "state_seq": seq,
    }))
    .into_response()
}

/// Instant (<1ms) Resume: re-enables the warm capture streams without reopening WASAPI or reloading models.
/// If the stream died while paused, transparently reopens using the saved device/app settings.
pub(crate) async fn api_live_resume(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let (alive, need_reopen) = {
        let cap = st.capture.lock();
        let has_streams = capture_has_streams(&cap);
        let dead = (cap
            .loopback
            .as_ref()
            .map(|s| !s.is_alive())
            .unwrap_or(false))
            || (cap.mic.as_ref().map(|s| !s.is_alive()).unwrap_or(false))
            || ({
                #[cfg(windows)]
                {
                    cap.process_loopback
                        .as_ref()
                        .map(|s| !s.is_alive())
                        .unwrap_or(false)
                }
                #[cfg(not(windows))]
                {
                    false
                }
            });
        (has_streams, !has_streams || dead)
    };

    if alive && !need_reopen {
        let (sid, target_app, capture_mode, seq) = {
            let mut cap = st.capture.lock();
            set_streams_paused(&cap, false);
            cap.paused = false;
            let seq = st.live_state_seq.fetch_add(1, Ordering::SeqCst) + 1;
            (
                cap.active_session_id,
                cap.target_app.clone(),
                cap.capture_mode.clone(),
                seq,
            )
        };
        st.watchdog.heartbeat("audio_loopback", "healthy");
        return Json(json!({
            "ok": true,
            "running": true,
            "paused": false,
            "resumed_fast": true,
            "session_id": sid,
            "target_app": target_app,
            "capture_mode": capture_mode,
            "state_seq": seq,
        }))
        .into_response();
    }

    let ok = reopen_capture_from_saved(&st).await;
    let (sid, target_app, capture_mode, seq) = {
        let cap = st.capture.lock();
        let seq = st.live_state_seq.fetch_add(1, Ordering::SeqCst) + 1;
        (
            cap.active_session_id,
            cap.target_app.clone(),
            cap.capture_mode.clone(),
            seq,
        )
    };
    if ok {
        st.watchdog.heartbeat("audio_loopback", "healthy");
    }
    Json(json!({
        "ok": ok,
        "running": ok,
        "paused": false,
        "resumed_fast": false,
        "session_id": sid,
        "target_app": target_app,
        "capture_mode": capture_mode,
        "state_seq": seq,
    }))
    .into_response()
}

/// End the live translation session cleanly (stops capture threads off-lock, saves transcript bundle).
/// Loaded ASR & LLM models remain warm so starting the next session is instant!
pub(crate) async fn api_live_stop(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let (old_handles, ended_sid, seq) = {
        let mut cap = st.capture.lock();
        let taken = take_and_signal_handles(&mut cap);
        cap.paused = false;
        cap.capture_mode = "idle".into();
        cap.target_app = None;
        let sid = cap.active_session_id.take();
        let seq = st.live_state_seq.fetch_add(1, Ordering::SeqCst) + 1;
        (taken, sid, seq)
    };

    // Finalize UI partials immediately before joining threads off-thread.
    finalize_recent_partials(&st);
    st.watchdog.heartbeat("audio_loopback", "idle");

    let saved_path = tokio::task::spawn_blocking({
        let st_c = st.clone();
        move || {
            stop_taken_handles_blocking(old_handles);
            if let Some(sid) = ended_sid {
                let retain = st_c.pipeline_cfg.lock().retain_voiceprints;
                let store = st_c.store.lock();
                let _ = store.end_session(sid, unix_now());
                if !retain {
                    let _ = store.clear_session_voice_data(sid);
                }
                drop(store);
                st_c.diarize_clusterer.lock().reset(None);
            }
            if !st_c.pipeline_cfg.lock().privacy_mode {
                let lines = st_c.recent.lock().clone();
                live_pro::save_live_session_bundle(&st_c.data_dir, &lines)
            } else {
                None
            }
        }
    })
    .await
    .ok()
    .flatten();

    Json(json!({
        "running": false,
        "paused": false,
        "session_id": Value::Null,
        "state_seq": seq,
        "transcript_saved": saved_path,
    }))
    .into_response()
}

pub(crate) async fn api_live_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let cap = st.capture.lock();
    let has_proc_loop = {
        #[cfg(windows)]
        {
            cap.process_loopback.is_some()
        }
        #[cfg(not(windows))]
        {
            false
        }
    };
    let running = capture_has_streams(&cap);
    let paused = running && cap.paused;
    let eng = st.transcribe.status();
    Json(json!({
        "running": running,
        "paused": paused,
        "listening": running && !paused,
        "loopback_active": cap.loopback.is_some() || has_proc_loop,
        "capture_mode": cap.capture_mode,
        "mic_active": cap.mic.is_some(),
        "session_id": cap.active_session_id,
        "target_app": cap.target_app,
        "state_seq": st.live_state_seq.load(Ordering::Relaxed),
        "asr_loaded": eng.loaded,
        "asr_model": eng.model_id,
        "asr_inferring": eng.inferring,
        "bootstrap_in_progress": st.bootstrap_in_progress.load(Ordering::Relaxed),
    }))
    .into_response()
}

pub(crate) async fn api_telemetry(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let rx = st.telemetry_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(tel) => serde_json::to_string(&tel)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(10))))
}

// ── Live Subtitles & SQLite Persistence ──

pub(crate) async fn api_state(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let lines = st.recent.lock().clone();
    let reset_gen = st.live_reset_gen.load(Ordering::Relaxed);
    let state_seq = st.live_state_seq.load(Ordering::Relaxed);
    let (running, paused, session_id, target_app) = {
        let cap = st.capture.lock();
        let r = capture_has_streams(&cap);
        (
            r,
            r && cap.paused,
            cap.active_session_id,
            cap.target_app.clone(),
        )
    };
    let eng = st.transcribe.status();
    Json(json!({
        "lines": lines,
        "reset_gen": reset_gen,
        "state_seq": state_seq,
        "running": running,
        "paused": paused,
        "listening": running && !paused,
        "session_id": session_id,
        "target_app": target_app,
        "asr_loaded": eng.loaded,
        "asr_model": eng.model_id,
        "asr_inferring": eng.inferring,
        "bootstrap_in_progress": st.bootstrap_in_progress.load(Ordering::Relaxed),
        "watchdog_panic_count": st.watchdog.panic_count.load(Ordering::Relaxed),
    }))
    .into_response()
}

pub(crate) const MAX_SUBTITLE_TEXT_CHARS: usize = 2_000;
pub(crate) const MAX_SUBTITLE_LANG_CHARS: usize = 35;

pub(crate) async fn api_publish(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(line): Json<LiveSubtitleLine>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if line.original.chars().count() > MAX_SUBTITLE_TEXT_CHARS
        || line.translation.chars().count() > MAX_SUBTITLE_TEXT_CHARS
        || line.lang.chars().count() > MAX_SUBTITLE_LANG_CHARS
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "subtitle text exceeds maximum allowed length" })),
        )
            .into_response();
    }
    st.record_and_broadcast(line);
    StatusCode::ACCEPTED.into_response()
}

pub(crate) async fn api_events(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let rx = st.tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(line) => serde_json::to_string(&line)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

// ── SQLite FTS5 BM25 Sessions & Export ──

#[derive(Deserialize)]
pub(crate) struct SearchParams {
    pub(crate) q: String,
    pub(crate) limit: Option<usize>,
}

#[derive(Deserialize)]
pub(crate) struct ExportParams {
    pub(crate) format: Option<String>,
    pub(crate) speakers: Option<String>,
}

#[derive(Deserialize)]
pub(crate) struct RenameSessionReq {
    pub(crate) title: String,
}

#[derive(Deserialize)]
pub(crate) struct PruneSessionsReq {
    #[serde(default)]
    pub(crate) empty_only: bool,
    pub(crate) older_than_days: Option<f64>,
    #[serde(default)]
    pub(crate) voice_only: bool,
}

#[derive(Deserialize)]
pub(crate) struct UpdateSpeakerReq {
    pub(crate) gender_hint: Option<String>,
    pub(crate) color_idx: Option<i64>,
}

#[derive(Deserialize)]
pub(crate) struct MergeSpeakersReq {
    pub(crate) from_speaker_id: i64,
    pub(crate) into_speaker_id: i64,
}

pub(crate) async fn api_sessions(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let active_id = st.capture.lock().active_session_id;
    let sessions = st.store.lock().list_sessions(200).unwrap_or_default();
    Json(json!({ "sessions": sessions, "active_session_id": active_id })).into_response()
}

pub(crate) async fn api_session_rename(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<RenameSessionReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let title = req.title.trim();
    if title.is_empty() || title.chars().count() > 160 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "Title must be 1 to 160 characters." })),
        )
            .into_response();
    }
    match st.store.lock().rename_session(id, title) {
        Ok(true) => Json(json!({ "ok": true, "id": id, "title": title })).into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "Session not found" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_session_delete(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if st.capture.lock().active_session_id == Some(id) {
        return (
            StatusCode::CONFLICT,
            Json(json!({ "ok": false, "error": "Cannot delete the active live session. Stop listening first." })),
        )
            .into_response();
    }
    match st.store.lock().delete_session(id) {
        Ok(true) => Json(json!({ "ok": true, "id": id })).into_response(),
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "Session not found" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_sessions_prune(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<PruneSessionsReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let active_id = st.capture.lock().active_session_id;
    let cutoff = req
        .older_than_days
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| unix_now() - d * 86_400.0);
    match st
        .store
        .lock()
        .prune_sessions(req.empty_only, cutoff, req.voice_only, active_id)
    {
        Ok((sessions_deleted, prototypes_deleted)) => Json(json!({
            "ok": true,
            "sessions_deleted": sessions_deleted,
            "prototypes_deleted": prototypes_deleted,
        }))
        .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_session_voice_data_delete(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match st.store.lock().clear_session_voice_data(id) {
        Ok(deleted) => {
            if st.capture.lock().active_session_id == Some(id) {
                st.diarize_clusterer.lock().clear_prototypes_keep_ids();
            }
            Json(json!({ "ok": true, "id": id, "prototypes_deleted": deleted })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_session_speakers(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let speakers = st.store.lock().list_session_speakers(id).unwrap_or_default();
    Json(json!({ "ok": true, "session_id": id, "speakers": speakers })).into_response()
}

pub(crate) async fn api_session_speaker_update(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath((id, speaker_id)): AxumPath<(i64, i64)>,
    Json(req): Json<UpdateSpeakerReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let gender_hint = req.gender_hint.as_deref();
    match st
        .store
        .lock()
        .update_session_speaker(id, speaker_id, gender_hint, req.color_idx)
    {
        Ok(true) => {
            let speakers = st.store.lock().list_session_speakers(id).unwrap_or_default();
            Json(json!({ "ok": true, "session_id": id, "speakers": speakers })).into_response()
        }
        Ok(false) => (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": "Speaker not found in session" })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_session_speakers_merge(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Json(req): Json<MergeSpeakersReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if req.from_speaker_id == req.into_speaker_id
        || req.from_speaker_id <= 0
        || req.into_speaker_id <= 0
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "Choose two distinct valid speakers to merge." })),
        )
            .into_response();
    }
    match st
        .store
        .lock()
        .merge_session_speakers(id, req.from_speaker_id, req.into_speaker_id, 5)
    {
        Ok(moved) => {
            // If merging inside the active live session, update in-memory clusterer & recent lines too.
            if st.capture.lock().active_session_id == Some(id) {
                st.diarize_clusterer
                    .lock()
                    .merge_speakers(req.from_speaker_id, req.into_speaker_id);
                let from_lbl = format!("spk:{}", req.from_speaker_id);
                let into_lbl = format!("spk:{}", req.into_speaker_id);
                let mut recent = st.recent.lock();
                for ln in recent.iter_mut() {
                    if ln.speaker == from_lbl {
                        ln.speaker = into_lbl.clone();
                        let _ = st.tx.send(ln.clone());
                    }
                }
            }
            let speakers = st.store.lock().list_session_speakers(id).unwrap_or_default();
            Json(json!({
                "ok": true,
                "session_id": id,
                "moved_entries": moved,
                "speakers": speakers,
            }))
            .into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_session_export(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<i64>,
    Query(p): Query<ExportParams>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let include_speakers = matches!(
        p.speakers.as_deref().map(str::trim),
        Some("1" | "true" | "yes")
    );
    let store = st.store.lock();
    let entries = store.get_entries(id).unwrap_or_default();
    let chapters = store.get_chapters(id).unwrap_or_default();
    let title = store
        .get_session_title(id)
        .ok()
        .flatten()
        .filter(|t| !t.trim().is_empty())
        .unwrap_or_else(|| format!("Session #{id}"));
    let fmt = p.format.unwrap_or_else(|| "md".into()).to_ascii_lowercase();
    let content = match fmt.as_str() {
        "srt" => render_srt_opts(&entries, include_speakers),
        "ass" => engine_storage::render_ass_opts(&title, &entries, include_speakers),
        "vtt" => live_pro::export_entries_format_opts(&entries, "vtt", include_speakers),
        "jsonl" => live_pro::export_entries_format_opts(&entries, "jsonl", include_speakers),
        "txt" => live_pro::export_entries_format_opts(&entries, "txt", include_speakers),
        _ => render_markdown(&title, &entries, &chapters),
    };
    Json(json!({ "session_id": id, "format": fmt, "content": content })).into_response()
}

pub(crate) async fn api_search(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Query(p): Query<SearchParams>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let hits = st
        .store
        .lock()
        .search_bm25(&p.q, p.limit.unwrap_or(25))
        .unwrap_or_default();
    Json(json!({ "hits": hits })).into_response()
}

pub(crate) async fn api_app_rules(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(json!({ "rules": st.app_rules.lock().clone() })).into_response()
}

// ── Windows DPAPI Credential Vault (OpenCode Multi-Provider) ──

pub(crate) async fn api_vault_list(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let mut ids = st.vault.list_connected_ids().unwrap_or_default();
    for id in st.vault_v2.connected_provider_ids() {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    Json(json!({ "connected": ids })).into_response()
}

pub(crate) async fn api_vault_connect(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(cred): Json<ProviderCredential>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let _ = st
        .vault_v2
        .upsert_account(engine_providers::AccountUpsertReq {
            id: None,
            provider_id: cred.provider_id.clone(),
            label: Some("Default".into()),
            auth_kind: Some(engine_providers::AuthKind::ApiKey),
            api_key: Some(cred.api_key.clone()),
            clear_key: false,
            base_url: cred.base_url.clone(),
            auth_header_mode: None,
            setup_vars: None,
            extra_headers: None,
            default_models: cred.default_model.clone().map(|m| {
                engine_providers::DefaultModelsByRole {
                    translation: Some(m),
                    ..Default::default()
                }
            }),
            activate: Some(true),
        });
    match st.vault.set_provider(&cred) {
        Ok(()) => {
            st.emit_provider_event(
                "credential.updated",
                json!({ "provider_id": cred.provider_id }),
            );
            Json(json!({ "ok": true, "provider_id": cred.provider_id })).into_response()
        }
        Err(e) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(json!({ "error": redact_secrets(&e.to_string()) })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_vault_delete(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let r1 = st.vault.remove_provider(&id).unwrap_or(false);
    let r2 = st.vault_v2.remove_provider(&id).unwrap_or(false);
    st.emit_provider_event(
        "credential.updated",
        json!({ "provider_id": id, "removed": r1 || r2 }),
    );
    Json(json!({ "ok": true, "removed": r1 || r2 })).into_response()
}

// ── Live Multi-Provider Translator ──

#[derive(Deserialize)]
pub(crate) struct TranslateApiReq {
    pub(crate) provider_id: String,
    pub(crate) model: Option<String>,
    pub(crate) base_url: Option<String>,
    pub(crate) api_key: Option<String>,
    pub(crate) text: String,
    pub(crate) source_lang: Option<String>,
    pub(crate) target_lang: String,
    pub(crate) glossary: Option<String>,
    pub(crate) publish: Option<bool>,
    #[serde(default)]
    pub(crate) skip_cache: Option<bool>,
}

#[derive(Debug, Clone)]
pub(crate) struct TranslateDetailedResult {
    pub(crate) translation: String,
    pub(crate) used_provider: String,
    pub(crate) used_model: String,
    pub(crate) fallback_used: bool,
    pub(crate) cached: bool,
    pub(crate) leak_retried: bool,
}

#[derive(Deserialize)]
pub(crate) struct TranslateBatchReq {
    pub(crate) provider_id: String,
    pub(crate) model: Option<String>,
    pub(crate) base_url: Option<String>,
    pub(crate) api_key: Option<String>,
    pub(crate) source_lang: Option<String>,
    pub(crate) target_lang: String,
    pub(crate) glossary: Option<String>,
    pub(crate) items: Vec<String>,
    #[serde(default)]
    pub(crate) concurrency: Option<usize>,
    #[serde(default)]
    pub(crate) skip_cache: Option<bool>,
}

pub(crate) fn default_base_url(provider_id: &str) -> &'static str {
    match provider_id {
        "lmstudio" => "http://127.0.0.1:1234/v1",
        "ollama" => "http://127.0.0.1:11434/v1",
        "local-gguf" => "http://127.0.0.1:8080/v1",
        "openai" => "https://api.openai.com/v1",
        "anthropic" | "anthropic-compatible" => "https://api.anthropic.com/v1",
        "google" => "https://generativelanguage.googleapis.com/v1beta/openai",
        "deepseek" => "https://api.deepseek.com/v1",
        "openrouter" => "https://openrouter.ai/api/v1",
        "groq" => "https://api.groq.com/openai/v1",
        "xai" => "https://api.x.ai/v1",
        "mistral" => "https://api.mistral.ai/v1",
        "alibaba" => "https://dashscope-intl.aliyuncs.com/compatible-mode/v1",
        "moonshot" => "https://api.moonshot.ai/v1",
        "cerebras" => "https://api.cerebras.ai/v1",
        "fireworks" => "https://api.fireworks.ai/inference/v1",
        "togetherai" => "https://api.together.xyz/v1",
        "deepinfra" => "https://api.deepinfra.com/v1/openai",
        _ => "http://127.0.0.1:1234/v1",
    }
}

pub(crate) fn is_loopback_url(url: &str) -> bool {
    let Ok(parsed) = reqwest::Url::parse(url.trim()) else {
        return false;
    };
    if !matches!(parsed.scheme(), "http" | "https") {
        return false;
    }
    let Some(host) = parsed.host_str() else {
        return false;
    };
    let host = host.trim_matches(['[', ']']);
    if let Ok(ip) = host.parse::<std::net::IpAddr>() {
        return match ip {
            std::net::IpAddr::V4(v4) => v4.is_loopback(),
            std::net::IpAddr::V6(v6) => {
                v6.is_loopback() || v6.to_ipv4_mapped().is_some_and(|v4| v4.is_loopback())
            }
        };
    }
    host.trim_end_matches('.').eq_ignore_ascii_case("localhost")
}

pub(crate) fn strip_thinking_tags(text: &str) -> String {
    let mut out = text.trim().to_string();
    while let Some(start) = out.find("<think>") {
        if let Some(end_rel) = out[start..].find("</think>") {
            let end = start + end_rel + "</think>".len();
            out.replace_range(start..end, "");
        } else {
            out.truncate(start);
            break;
        }
    }
    out.trim().to_string()
}

pub(crate) fn human_lang_name(code: &str) -> &str {
    match code.trim().to_ascii_lowercase().as_str() {
        "zh" | "zh-cn" | "zh-tw" | "chinese" => "Chinese",
        "en" | "en-us" | "en-gb" | "english" => "English",
        "fa" | "persian" | "farsi" => "Persian (Farsi)",
        "ja" | "jp" | "japanese" => "Japanese",
        "ko" | "korean" => "Korean",
        "de" | "german" => "German",
        "fr" | "french" => "French",
        "es" | "spanish" => "Spanish",
        "ar" | "arabic" => "Arabic",
        "ru" | "russian" => "Russian",
        "tr" | "turkish" => "Turkish",
        "auto" | "" => "the detected source language",
        _ => code.trim(),
    }
}

pub(crate) async fn execute_translation(
    st: &DaemonState,
    req: &TranslateApiReq,
) -> Result<String, String> {
    execute_translation_with_context(st, req, None, None).await
}

pub(crate) async fn execute_translation_with_context(
    st: &DaemonState,
    req: &TranslateApiReq,
    context_pairs: Option<&[(String, String)]>,
    preset_override: Option<&str>,
) -> Result<String, String> {
    let pid = engine_providers::canonical_provider_alias(&req.provider_id);
    let stored = st.vault.get_provider(&req.provider_id).ok().flatten();
    let explicit_key = req.api_key.clone().filter(|s| !s.is_empty());
    let local_llm_url = if pid == "local-gguf" {
        st.llm_mgr.lock().base_url()
    } else {
        None
    };
    let override_base = req.base_url.clone().filter(|s| !s.trim().is_empty());
    // Never send a stored vault API key to a caller-supplied override URL (v1 & v2 guard).
    let v2_active = st.vault_v2.get_active_credential(&pid, &[], false);
    let has_stored_key = stored
        .as_ref()
        .is_some_and(|c| !c.api_key.trim().is_empty())
        || v2_active.as_ref().is_some_and(|c| {
            !c.api_key.trim().is_empty()
                || c.oauth.is_some()
                || c.extra_headers
                    .keys()
                    .any(|k| engine_providers::is_sensitive_header(k))
        })
        || st.vault_v2.get_custom_provider(&pid).is_some_and(|c| {
            c.extra_headers
                .keys()
                .any(|k| engine_providers::is_sensitive_header(k))
        });
    if explicit_key.is_none() && override_base.is_some() && has_stored_key {
        let expected = local_llm_url
            .clone()
            .or_else(|| st.vault_v2.get_custom_provider(&pid).map(|c| c.base_url))
            .or_else(|| stored.as_ref().and_then(|c| c.base_url.clone()))
            .or_else(|| v2_active.as_ref().and_then(|c| c.base_url.clone()))
            .or_else(|| {
                st.catalog
                    .get_provider(&pid)
                    .and_then(|p| p.default_base_url)
            });
        let allowed = expected.as_deref().is_some_and(|ex| {
            crate::providers_api::base_urls_equal(override_base.as_deref().unwrap_or(""), ex)
        });
        if !allowed {
            return Err("Refusing to send stored vault API key to a custom base_url; provide api_key explicitly.".into());
        }
    }

    let src_name = human_lang_name(req.source_lang.as_deref().unwrap_or("auto"));
    let tgt_name = human_lang_name(&req.target_lang);
    let (preset, custom_p, glossary_pairs, ctx_limit, variant_policy, tr_variant) = {
        let c = st.pipeline_cfg.lock();
        (
            preset_override
                .filter(|s| !s.trim().is_empty())
                .map(String::from)
                .unwrap_or_else(|| c.prompt_preset.clone()),
            c.custom_prompt.clone(),
            c.glossary_pairs.clone(),
            c.context_turns.min(12) as usize,
            c.live_variant_policy.clone(),
            c.translation_variant.clone(),
        )
    };
    let sys = live_pro::build_translation_system_prompt(
        &preset,
        src_name,
        tgt_name,
        req.glossary.as_deref(),
        Some(&custom_p),
        &glossary_pairs,
    );
    let mut chat_msgs = Vec::new();
    if let Some(ctx) = context_pairs.filter(|_| ctx_limit > 0) {
        let start = ctx.len().saturating_sub(ctx_limit);
        for (orig_c, tr_c) in &ctx[start..] {
            chat_msgs.push(engine_providers::ChatMessage {
                role: "user".into(),
                content: orig_c.clone(),
            });
            chat_msgs.push(engine_providers::ChatMessage {
                role: "assistant".into(),
                content: tr_c.clone(),
            });
        }
    }
    let src_lang_raw = req.source_lang.as_deref().unwrap_or("auto");
    chat_msgs.push(engine_providers::ChatMessage {
        role: "user".into(),
        content: if crate::pipeline::is_chinese_source(src_lang_raw) {
            crate::pipeline::normalize_ta_pronouns(&req.text, context_pairs.unwrap_or(&[]))
        } else {
            req.text.clone()
        },
    });

    let eff_model = req
        .model
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| stored.as_ref().and_then(|c| c.default_model.clone()))
        .unwrap_or_default();
    let eff_key = explicit_key.or_else(|| stored.as_ref().map(|c| c.api_key.clone()));
    let eff_base = if pid == "local-gguf" {
        override_base.or(local_llm_url)
    } else {
        override_base
            .or(local_llm_url)
            .or_else(|| stored.as_ref().and_then(|c| c.base_url.clone()))
    };

    let mref = engine_providers::ModelRef::new(&pid, eff_model).with_variant(tr_variant);
    let outcome = crate::providers_api::execute_routed_text(
        st,
        "translate",
        &mref,
        sys,
        chat_msgs,
        None,
        &variant_policy,
        false,
        eff_key.as_deref(),
        eff_base.as_deref(),
    )
    .await?;
    Ok(live_pro::clean_subtitle_translation(
        &req.text,
        &outcome.text,
        &req.target_lang,
    ))
}

/// Runs translation with:
/// 1. LRU cache lookup (when no custom key/base/context and `skip_cache != true`)
/// 2. Source-language leak / Japanese-Chinese echo / verbatim-echo detection
/// 3. One strict retry on primary, then automatic walk over `fallback_chain`
pub(crate) async fn execute_translation_guarded(
    st: &DaemonState,
    req: &TranslateApiReq,
) -> Result<TranslateDetailedResult, String> {
    let pid = engine_providers::canonical_provider_alias(&req.provider_id);
    let src_lang_raw = req.source_lang.as_deref().unwrap_or("auto");
    let src_name = human_lang_name(src_lang_raw);
    let tgt_name = human_lang_name(&req.target_lang);
    let (preset, custom_p, glossary_pairs, variant_policy, tr_variant, fallback_chain) = {
        let c = st.pipeline_cfg.lock();
        (
            c.prompt_preset.clone(),
            c.custom_prompt.clone(),
            c.glossary_pairs.clone(),
            c.live_variant_policy.clone(),
            c.translation_variant.clone(),
            c.fallback_chain.clone(),
        )
    };
    let stored = st.vault.get_provider(&req.provider_id).ok().flatten();
    let eff_model = req
        .model
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| stored.as_ref().and_then(|c| c.default_model.clone()))
        .unwrap_or_default();
    let explicit_key = req.api_key.clone().filter(|s| !s.is_empty());
    let override_base = req.base_url.clone().filter(|s| !s.trim().is_empty());
    let can_use_cache = !req.skip_cache.unwrap_or(false)
        && explicit_key.is_none()
        && override_base.is_none();
    let cache_key = format!(
        "api|{}|{}|{}|{}|{}|{}|{}",
        pid,
        eff_model,
        preset,
        src_lang_raw,
        req.target_lang,
        req.glossary.as_deref().unwrap_or(""),
        req.text.trim()
    );
    if can_use_cache {
        if let Some(hit) = st.translation_cache.lock().get(&cache_key) {
            return Ok(TranslateDetailedResult {
                translation: hit,
                used_provider: pid,
                used_model: eff_model,
                fallback_used: false,
                cached: true,
                leak_retried: false,
            });
        }
    }

    let primary_res = execute_translation_with_context(st, req, None, None).await;
    let mut leak_retried = false;
    let mut best_clean: Option<String> = None;

    if let Ok(clean) = &primary_res {
        if !engine_core::translation_looks_untranslated(
            src_lang_raw,
            &req.target_lang,
            &req.text,
            clean,
        ) {
            if can_use_cache {
                st.translation_cache.lock().put(cache_key, clean.clone());
            }
            return Ok(TranslateDetailedResult {
                translation: clean.clone(),
                used_provider: pid,
                used_model: eff_model,
                fallback_used: false,
                cached: false,
                leak_retried: false,
            });
        }
        best_clean = Some(clean.clone());
        leak_retried = true;

        // Strict single retry on the primary route before paying fallback latency.
        let sys_strict = format!(
            "{}\n\nIMPORTANT: your previous answer leaked or echoed {src_name} text. Rewrite the entire output ONLY in {tgt_name} with zero {src_name} characters.{}",
            live_pro::build_translation_system_prompt(
                &preset,
                src_name,
                tgt_name,
                req.glossary.as_deref(),
                Some(&custom_p),
                &glossary_pairs,
            ),
            if tgt_name.to_ascii_lowercase().contains("japanese") {
                " Use natural Japanese with Hiragana/Katakana + Kanji, NOT Chinese."
            } else {
                ""
            }
        );
        let retry_msg = vec![engine_providers::ChatMessage {
            role: "user".into(),
            content: if crate::pipeline::is_chinese_source(src_lang_raw) {
                crate::pipeline::normalize_ta_pronouns(&req.text, &[])
            } else {
                req.text.clone()
            },
        }];
        let mref = engine_providers::ModelRef::new(&pid, eff_model.clone()).with_variant(tr_variant);
        let eff_key = explicit_key
            .clone()
            .or_else(|| stored.as_ref().map(|c| c.api_key.clone()));
        let local_llm_url = if pid == "local-gguf" {
            st.llm_mgr.lock().base_url()
        } else {
            None
        };
        let eff_base = if pid == "local-gguf" {
            override_base.clone().or(local_llm_url)
        } else {
            override_base
                .clone()
                .or(local_llm_url)
                .or_else(|| stored.as_ref().and_then(|c| c.base_url.clone()))
        };
        if let Ok(o) = crate::providers_api::execute_routed_text(
            st,
            "translate",
            &mref,
            sys_strict,
            retry_msg,
            None,
            &variant_policy,
            false,
            eff_key.as_deref(),
            eff_base.as_deref(),
        )
        .await
        {
            let retry_clean =
                live_pro::clean_subtitle_translation(&req.text, &o.text, &req.target_lang);
            if !engine_core::translation_looks_untranslated(
                src_lang_raw,
                &req.target_lang,
                &req.text,
                &retry_clean,
            ) {
                if can_use_cache {
                    st.translation_cache
                        .lock()
                        .put(cache_key, retry_clean.clone());
                }
                return Ok(TranslateDetailedResult {
                    translation: retry_clean,
                    used_provider: pid,
                    used_model: eff_model,
                    fallback_used: false,
                    cached: false,
                    leak_retried: true,
                });
            }
            best_clean = Some(retry_clean);
        }
    }

    // Walk fallback chain (skipping primary and respecting Privacy Mode inside execute_routed_text).
    let mut last_err = primary_res
        .err()
        .unwrap_or_else(|| format!("Translation leaked or echoed {src_name} text"));
    for hop in fallback_chain {
        let hop_pid = engine_providers::canonical_provider_alias(&hop.provider_id);
        if hop_pid == pid && hop.model == eff_model {
            continue;
        }
        let hop_req = TranslateApiReq {
            provider_id: hop.provider_id.clone(),
            model: Some(hop.model.clone()),
            base_url: None,
            api_key: None,
            text: req.text.clone(),
            source_lang: req.source_lang.clone(),
            target_lang: req.target_lang.clone(),
            glossary: req.glossary.clone(),
            publish: Some(false),
            skip_cache: Some(true),
        };
        match execute_translation_with_context(st, &hop_req, None, None).await {
            Ok(fb_clean)
                if !engine_core::translation_looks_untranslated(
                    src_lang_raw,
                    &req.target_lang,
                    &req.text,
                    &fb_clean,
                ) =>
            {
                if can_use_cache {
                    st.translation_cache.lock().put(cache_key, fb_clean.clone());
                }
                return Ok(TranslateDetailedResult {
                    translation: fb_clean,
                    used_provider: hop_pid,
                    used_model: hop.model,
                    fallback_used: true,
                    cached: false,
                    leak_retried,
                });
            }
            Ok(_) => {
                last_err = format!(
                    "Fallback {}/{} also leaked/echoed {src_name}",
                    hop.provider_id, hop.model
                );
            }
            Err(e) => {
                last_err = format!("{last_err} | fallback {}/{}: {e}", hop.provider_id, hop.model);
            }
        }
    }

    // Last resort: return error if primary failed completely, or return best_clean only with explicit leak flag?
    // Returning error forces callers/tests to see untranslated leaks clearly instead of pretending success.
    let _ = best_clean;
    Err(last_err)
}

pub(crate) async fn api_translate(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<TranslateApiReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    match execute_translation_guarded(&st, &req).await {
        Ok(res) => {
            if req.publish.unwrap_or(false) {
                let line = LiveSubtitleLine {
                    id: (unix_now() * 1000.0) as u64,
                    speaker: "them".into(),
                    original: req.text.clone(),
                    translation: res.translation.clone(),
                    lang: req.source_lang.clone().unwrap_or_else(|| "auto".into()),
                    partial: false,
                };
                let _ = st.tx.send(line);
            }
            Json(json!({
                "ok": true,
                "translation": res.translation,
                "used_provider": res.used_provider,
                "used_model": res.used_model,
                "fallback_used": res.fallback_used,
                "cached": res.cached,
                "leak_retried": res.leak_retried,
            }))
            .into_response()
        }
        Err(err) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": err })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_translate_batch(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<TranslateBatchReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let items = req.items;
    if items.len() > 200 {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "Maximum 200 items per batch" })),
        )
            .into_response();
    }
    let conc = req.concurrency.unwrap_or(4).clamp(1, 12);
    let sem = Arc::new(tokio::sync::Semaphore::new(conc));
    let t_batch = Instant::now();
    let futs = items.into_iter().map(|text| {
        let st_c = st.clone();
        let sem_c = sem.clone();
        let item_req = TranslateApiReq {
            provider_id: req.provider_id.clone(),
            model: req.model.clone(),
            base_url: req.base_url.clone(),
            api_key: req.api_key.clone(),
            text,
            source_lang: req.source_lang.clone(),
            target_lang: req.target_lang.clone(),
            glossary: req.glossary.clone(),
            publish: Some(false),
            skip_cache: req.skip_cache,
        };
        async move {
            let _permit = sem_c.acquire().await;
            let t0 = Instant::now();
            match execute_translation_guarded(&st_c, &item_req).await {
                Ok(res) => json!({
                    "ok": true,
                    "translation": res.translation,
                    "used_provider": res.used_provider,
                    "used_model": res.used_model,
                    "fallback_used": res.fallback_used,
                    "cached": res.cached,
                    "leak_retried": res.leak_retried,
                    "ms": t0.elapsed().as_millis() as u64,
                }),
                Err(err) => json!({
                    "ok": false,
                    "error": err,
                    "ms": t0.elapsed().as_millis() as u64,
                }),
            }
        }
    });
    let results = futures_util::future::join_all(futs).await;
    Json(json!({
        "ok": true,
        "concurrency": conc,
        "total_ms": t_batch.elapsed().as_millis() as u64,
        "results": results,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub(crate) struct AnkiReq {
    pub(crate) url: Option<String>,
    pub(crate) deck: Option<String>,
    pub(crate) model: Option<String>,
    pub(crate) original: Option<String>,
    pub(crate) translation: Option<String>,
}

pub(crate) async fn api_anki_test(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AnkiReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let url = req.url.unwrap_or_else(|| "http://127.0.0.1:8765".into());
    match st
        .http
        .post(&url)
        .json(&json!({ "action": "version", "version": 6 }))
        .send()
        .await
    {
        Ok(r) if r.status().is_success() => {
            let v: Value = r.json().await.unwrap_or_default();
            Json(json!({ "ok": true, "version": v["result"] })).into_response()
        }
        Ok(r) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": format!("HTTP {}", r.status()) })),
        )
            .into_response(),
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

pub(crate) async fn api_anki_add(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<AnkiReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let url = req.url.unwrap_or_else(|| "http://127.0.0.1:8765".into());
    let deck = req.deck.unwrap_or_else(|| "Default".into());
    let model = req.model.unwrap_or_else(|| "Basic".into());
    let front = req.original.unwrap_or_default();
    let back = req.translation.unwrap_or_default();
    let payload = json!({
        "action": "addNote",
        "version": 6,
        "params": {
            "note": {
                "deckName": deck,
                "modelName": model,
                "fields": { "Front": front, "Back": back },
                "tags": ["seavoice"]
            }
        }
    });
    match st.http.post(&url).json(&payload).send().await {
        Ok(r) => {
            let v: Value = r.json().await.unwrap_or_default();
            if v["error"].is_null() {
                Json(json!({ "ok": true, "note_id": v["result"] })).into_response()
            } else {
                (
                    StatusCode::BAD_REQUEST,
                    Json(json!({ "ok": false, "error": v["error"] })),
                )
                    .into_response()
            }
        }
        Err(e) => (
            StatusCode::BAD_GATEWAY,
            Json(json!({ "ok": false, "error": e.to_string() })),
        )
            .into_response(),
    }
}

// ── Pipeline Config & Local Model Downloads (SSE) ──

pub(crate) async fn api_pipeline_get(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    Json(st.pipeline_cfg.lock().clone()).into_response()
}

pub(crate) async fn api_pipeline_set(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(mut cfg): Json<PipelineConfig>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    if !matches!(cfg.asr_tier.as_str(), "local" | "cloud-api" | "cloud-gpu")
        || !matches!(
            cfg.translation_tier.as_str(),
            "local" | "cloud-api" | "cloud-gpu"
        )
    {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({ "ok": false, "error": "invalid tier: expected local, cloud-api, or cloud-gpu" })),
        )
            .into_response();
    }
    cfg.context_turns = cfg.context_turns.min(12);
    if cfg.custom_prompt.chars().count() > 4_000 {
        cfg.custom_prompt = cfg.custom_prompt.chars().take(4_000).collect();
    }
    if cfg.vocabulary.chars().count() > 1_000 {
        cfg.vocabulary = cfg.vocabulary.chars().take(1_000).collect();
    }
    cfg.glossary_pairs = crate::pipeline::sanitize_glossary_pairs(&cfg.glossary_pairs);
    cfg.promote_after_failures = cfg.promote_after_failures.min(10);
    cfg.fallback_chain = crate::pipeline::normalize_fallback_chain(&cfg);
    // Keep legacy fallback fields aligned with the normalized chain so deleting
    // the last hop cannot resurrect an older fallback on the next save/load.
    cfg.fallback_provider_id = cfg.fallback_chain.first().map(|h| h.provider_id.clone());
    cfg.fallback_model = cfg.fallback_chain.first().map(|h| h.model.clone());
    let prev_cfg = {
        let mut guard = st.pipeline_cfg.lock();
        let prev = guard.clone();
        *guard = cfg.clone();
        prev
    };
    save_persisted_settings(&st);
    let prev_key = crate::pipeline::route_key_of(
        &prev_cfg.translation_provider_id,
        &prev_cfg.translation_model,
        prev_cfg.translation_variant.as_deref(),
    );
    let new_key = crate::pipeline::route_key_of(
        &cfg.translation_provider_id,
        &cfg.translation_model,
        cfg.translation_variant.as_deref(),
    );
    let route_switched = prev_key != new_key || prev_cfg.translation_tier != cfg.translation_tier;
    let need_redispatch = route_switched
        || prev_cfg.target_language != cfg.target_language
        || (cfg.privacy_mode && !prev_cfg.privacy_mode);
    if route_switched {
        // Only reset health/cooldown and announce a switch when the active
        // translation route actually changed — unrelated edits (vocabulary,
        // fallback ordering, threshold, etc.) must not wipe a quota cooldown
        // or abort healthy in-flight streams.
        st.record_route_success(&new_key);
        st.bump_config_gen();
        st.emit_provider_event(
            "route.config_switched",
            json!({
                "provider_id": cfg.translation_provider_id,
                "model": cfg.translation_model,
                "variant": cfg.translation_variant,
            }),
        );
        crate::pipeline::reconcile_pending_translations(st.clone());
    } else if need_redispatch {
        st.bump_config_gen();
        crate::pipeline::reconcile_pending_translations(st.clone());
    }
    Json(json!({ "ok": true, "config": cfg })).into_response()
}

pub(crate) async fn api_models_catalog(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let manifest = st.models.load_manifest().unwrap_or_default();
    let entries: Vec<Value> = builtin_downloadable_catalog()
        .into_iter()
        .map(|entry| {
            let installed = manifest.models.contains_key(&entry.id);
            json!({
                "id": entry.id,
                "name": entry.name,
                "category": entry.category,
                "runtime": entry.runtime,
                "quant": entry.quant,
                "size_bytes": entry.size_bytes,
                "installed": installed,
            })
        })
        .collect();
    Json(json!({ "models": entries })).into_response()
}

#[derive(Deserialize)]
pub(crate) struct ModelDownloadReq {
    pub(crate) model_id: String,
    pub(crate) custom_sources: Option<Vec<String>>,
}

pub(crate) async fn api_models_download(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    Json(req): Json<ModelDownloadReq>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let Some(spec) = builtin_downloadable_catalog()
        .into_iter()
        .find(|m| m.id == req.model_id)
    else {
        return (
            StatusCode::NOT_FOUND,
            Json(json!({ "ok": false, "error": format!("Unknown model id: {}", req.model_id) })),
        )
            .into_response();
    };

    let cancel = Arc::new(AtomicBool::new(false));
    st.download_cancels
        .lock()
        .insert(spec.id.clone(), cancel.clone());
    let sources = req.custom_sources.unwrap_or(spec.sources);
    let st_bg = st.clone();

    tokio::spawn(async move {
        let res = st_bg
            .models
            .download_verified(
                &spec.id,
                &sources,
                &spec.filename,
                spec.sha256.as_deref(),
                Some(spec.size_bytes),
                Some(&st_bg.download_tx),
                Some(&cancel),
            )
            .await;
        if let Ok((path, digest, size)) = res {
            let _ = st_bg.models.record_installed(InstalledModelRecord {
                id: spec.id.clone(),
                category: spec.category,
                runtime: spec.runtime,
                quant: spec.quant,
                file_path: path.to_string_lossy().into_owned(),
                sha256: digest,
                size_bytes: size,
            });
        }
        st_bg.download_cancels.lock().remove(&spec.id);
    });

    Json(json!({ "ok": true, "started": req.model_id })).into_response()
}

pub(crate) async fn api_models_cancel(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let found = if let Some(flag) = st.download_cancels.lock().get(&id) {
        flag.store(true, Ordering::SeqCst);
        true
    } else {
        false
    };
    Json(json!({ "ok": true, "cancelled": found })).into_response()
}

pub(crate) async fn api_models_progress(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, StatusCode> {
    check_host(&headers, st.allow_lan)?;
    let rx = st.download_tx.subscribe();
    let stream = BroadcastStream::new(rx).filter_map(|msg| match msg {
        Ok(p) => serde_json::to_string(&p)
            .ok()
            .map(|data| Ok(Event::default().data(data))),
        Err(_) => None,
    });
    Ok(Sse::new(stream).keep_alive(KeepAlive::new().interval(Duration::from_secs(15))))
}

pub(crate) async fn api_models_installed(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let manifest = st.models.load_manifest().unwrap_or_default();
    Json(manifest).into_response()
}

// ── Local & Cloud GPU Worker Supervisor + Global Hotkey Dictation ──

pub(crate) async fn api_worker_status(
    State(st): State<Arc<DaemonState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    if let Err(code) = check_host(&headers, st.allow_lan) {
        return code.into_response();
    }
    let eng_status = st.transcribe.status();
    let cfg = st.worker_cfg.lock().clone();
    let hw = st
        .hardware_cache
        .lock()
        .as_ref()
        .map(|(_, h)| h.clone())
        .unwrap_or_else(probe_local_hardware);
    let loaded_models: Vec<String> = eng_status.model_id.clone().into_iter().collect();
    let health = json!({
        "ok": true,
        "engine": "transcribe.cpp (pure Rust)",
        "gpu_name": if eng_status.is_gpu { eng_status.device_name.clone() } else { format!("{} · {}", eng_status.device_name, hw.gpu_name) },
        "vram_total_mb": hw.vram_total_mb,
        "vram_free_mb": hw.vram_free_mb,
        "vram_used_mb": hw.vram_total_mb.saturating_sub(hw.vram_free_mb),
        "backend": eng_status.backend,
        "backend_requested": eng_status.backend_requested,
        "fallback_reason": eng_status.fallback_reason,
        "is_gpu": eng_status.is_gpu,
        "vad_loaded": eng_status.vad_loaded,
        "asr_backends": ["transcribe-cpp", "silero-vad-v6.2"],
        "loaded_models": loaded_models,
        "last_error": eng_status.last_error,
        "load_ms": eng_status.load_ms,
    });
    Json(json!({
        "ok": true,
        "local_running": true,
        "engine": "transcribe.cpp (pure Rust)",
        "local_pid": std::process::id(),
        "local_port": Value::Null,
        "backend": eng_status.backend,
        "vad_loaded": eng_status.vad_loaded,
        "endpoint_url": "in-process://transcribe.cpp",
        "budget_cap_usd": cfg.budget_cap_usd,
        "idle_shutdown_min": cfg.idle_shutdown_min,
        "reachable": true,
        "health": health,
    }))
    .into_response()
}
