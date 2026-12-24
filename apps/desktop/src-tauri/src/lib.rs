use engine_daemon::{
    clear_live_subtitles, features::save_persisted_settings, serve, toggle_live_capture_quick,
    DaemonState,
};
use engine_native_win::{LiveMovieHotkeyAction, LiveMovieHotkeysHandle};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc, Mutex,
};
use std::time::Duration;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    LogicalPosition, LogicalSize, Manager, WindowEvent,
};

struct OverlayLockState {
    locked: Arc<AtomicBool>,
    is_shutting_down: Arc<AtomicBool>,
    frontend_ready: Arc<AtomicBool>,
    exit_prompt_native_open: Arc<AtomicBool>,
    daemon: Mutex<Option<Arc<DaemonState>>>,
    _movie_hotkeys: Mutex<Option<LiveMovieHotkeysHandle>>,
}

fn trigger_exit_confirmation(app: &tauri::AppHandle) {
    let Some(lock_st) = app.try_state::<OverlayLockState>() else {
        app.exit(0);
        return;
    };
    if lock_st.is_shutting_down.load(Ordering::SeqCst) {
        return;
    }
    if lock_st.frontend_ready.load(Ordering::SeqCst) {
        if let Some(main_win) = app.get_webview_window("main") {
            let _ = main_win.show();
            let _ = main_win.unminimize();
            let _ = main_win.set_focus();
            if main_win
                .eval("window.dispatchEvent(new CustomEvent('seavoice-close-requested'))")
                .is_ok()
            {
                return;
            }
        }
    }
    // Fallback when frontend isn't mounted yet or eval failed: native Win32 Yes/No dialog.
    if lock_st
        .exit_prompt_native_open
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return;
    }
    let app_c = app.clone();
    let flag = lock_st.exit_prompt_native_open.clone();
    std::thread::spawn(move || {
        let confirmed = engine_native_win::confirm_exit_dialog(
            "Exit SeaVoice?",
            "Close SeaVoice and stop all background processes, audio capture, downloads, overlay, and loaded local models?",
        );
        flag.store(false, Ordering::SeqCst);
        if confirmed {
            perform_full_shutdown_and_exit(app_c);
        }
    });
}

fn shutdown_daemon_resources_sync(app: &tauri::AppHandle) {
    let daemon_opt = if let Some(lock_st) = app.try_state::<OverlayLockState>() {
        lock_st.is_shutting_down.store(true, Ordering::SeqCst);
        // Drop global Windows hotkeys immediately so Ctrl+Alt+* are unregistered right away.
        if let Ok(mut hk) = lock_st._movie_hotkeys.lock() {
            let _ = hk.take();
        }
        lock_st.daemon.lock().ok().and_then(|g| g.clone())
    } else {
        None
    };

    if let Some(ov) = app.get_webview_window("overlay") {
        let _ = ov.hide();
        let _ = ov.close();
    }
    if let Some(main_win) = app.get_webview_window("main") {
        let _ = main_win.hide();
    }
    if let Some(d) = daemon_opt {
        d.shutdown_all();
    }
}

fn perform_full_shutdown_and_exit(app: tauri::AppHandle) {
    if let Some(lock_st) = app.try_state::<OverlayLockState>() {
        if lock_st
            .is_shutting_down
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
    }
    // Hide both windows immediately so closing feels instant while cleanup completes.
    if let Some(ov) = app.get_webview_window("overlay") {
        let _ = ov.hide();
    }
    if let Some(main_win) = app.get_webview_window("main") {
        let _ = main_win.hide();
    }
    std::thread::spawn(move || {
        shutdown_daemon_resources_sync(&app);
        app.exit(0);
    });
}

#[tauri::command]
fn mark_exit_handler_ready(state: tauri::State<'_, OverlayLockState>) {
    state.frontend_ready.store(true, Ordering::SeqCst);
}

#[tauri::command]
fn get_shutdown_summary(app: tauri::AppHandle) -> serde_json::Value {
    let overlay_visible = app
        .get_webview_window("overlay")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(false);
    let mut summary = app
        .try_state::<OverlayLockState>()
        .and_then(|st| st.daemon.lock().ok().and_then(|g| g.clone()))
        .map(|d| d.shutdown_summary())
        .unwrap_or_else(|| {
            serde_json::json!({
                "listening": false,
                "active_downloads": 0,
                "asr_model": serde_json::Value::Null,
                "vad_loaded": false,
                "llama_server_running": false,
                "lmstudio_model_loaded_by_us": serde_json::Value::Null,
                "lmstudio_server_started_by_us": false,
            })
        });
    if let Some(obj) = summary.as_object_mut() {
        obj.insert("overlay_visible".into(), serde_json::json!(overlay_visible));
    }
    summary
}

#[tauri::command]
fn quit_app_completely(app: tauri::AppHandle) -> Result<bool, String> {
    perform_full_shutdown_and_exit(app);
    Ok(true)
}

#[tauri::command]
fn get_daemon_url() -> String {
    "http://127.0.0.1:8787".to_string()
}

/// Per-install daemon auth token, delivered to the UI over Tauri IPC only.
/// Mutating daemon endpoints require it; web pages never see it.
#[tauri::command]
fn get_daemon_token(state: tauri::State<'_, OverlayLockState>) -> Option<String> {
    state
        .daemon
        .lock()
        .ok()
        .and_then(|g| g.as_ref().map(|d| d.auth_token.clone()))
}

/// Open an external http(s) URL in the default browser. WebView2 blocks
/// `window.open` for external links, so delegate to the OS shell handler.
#[tauri::command]
fn open_external_url(url: String) -> Result<(), String> {
    let parsed = tauri::Url::parse(&url).map_err(|e| format!("invalid URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("only http/https URLs are allowed".into());
    }
    #[cfg(windows)]
    {
        std::process::Command::new("rundll32")
            .args(["url.dll,FileProtocolHandler", parsed.as_str()])
            .spawn()
            .map_err(|e| format!("failed to open browser: {e}"))?;
    }
    #[cfg(not(windows))]
    {
        let cmd = if cfg!(target_os = "macos") {
            "open"
        } else {
            "xdg-open"
        };
        std::process::Command::new(cmd)
            .arg(parsed.as_str())
            .spawn()
            .map_err(|e| format!("failed to open browser: {e}"))?;
    }
    Ok(())
}

fn position_overlay_for_style(win: &tauri::WebviewWindow, style: &str) {
    let (w, h): (f64, f64) = if style == "stream" {
        (520.0, 340.0)
    } else {
        (920.0, 190.0)
    };
    let _ = win.set_size(LogicalSize::new(w, h));
    if let Ok(Some(mon)) = win.current_monitor().or_else(|_| win.primary_monitor()) {
        let scale = mon.scale_factor();
        let mw = mon.size().width as f64 / scale;
        let mh = mon.size().height as f64 / scale;
        let mx = mon.position().x as f64 / scale;
        let my = mon.position().y as f64 / scale;
        let (x, y) = if style == "stream" {
            (mx + (mw - w - 28.0).max(16.0), my + (mh - h - 72.0).max(24.0))
        } else {
            (mx + ((mw - w) / 2.0).max(16.0), my + (mh - h - 56.0).max(24.0))
        };
        let _ = win.set_position(LogicalPosition::new(x, y));
    }
}

fn restore_overlay_geometry(win: &tauri::WebviewWindow, state: &DaemonState) {
    let prefs = state.overlay_prefs.lock().clone();
    if let (Some(x), Some(y), Some(w), Some(h)) = (
        prefs.overlay_x,
        prefs.overlay_y,
        prefs.overlay_w,
        prefs.overlay_h,
    ) {
        let mut cw = (w as f64).clamp(360.0, 1600.0);
        let mut ch = (h as f64).clamp(110.0, 900.0);
        let mut cx = x as f64;
        let mut cy = y as f64;
        if let Ok(Some(mon)) = win.current_monitor().or_else(|_| win.primary_monitor()) {
            let scale = mon.scale_factor();
            let mw = mon.size().width as f64 / scale;
            let mh = mon.size().height as f64 / scale;
            let mx = mon.position().x as f64 / scale;
            let my = mon.position().y as f64 / scale;
            cw = cw.min((mw - 16.0).max(360.0));
            ch = ch.min((mh - 32.0).max(110.0));
            cx = cx.clamp(mx, mx + (mw - cw).max(0.0));
            cy = cy.clamp(my, my + (mh - ch).max(0.0));
        }
        let _ = win.set_size(LogicalSize::new(cw, ch));
        let _ = win.set_position(LogicalPosition::new(cx, cy));
    } else {
        position_overlay_for_style(win, &prefs.overlay_style);
    }
}

fn persist_overlay_window_geometry(win: &tauri::WebviewWindow, lock_st: &OverlayLockState) {
    if !win.is_visible().unwrap_or(false) {
        return;
    }
    if let (Ok(pos), Ok(sz), Ok(scale)) = (
        win.outer_position(),
        win.outer_size(),
        win.scale_factor(),
    ) {
        if let Ok(guard) = lock_st.daemon.lock() {
            if let Some(d) = guard.as_ref() {
                let lw = (sz.width as f64 / scale).round() as u32;
                let lh = (sz.height as f64 / scale).round() as u32;
                if lw < 200 || lh < 64 {
                    return;
                }
                {
                    let mut p = d.overlay_prefs.lock();
                    p.overlay_x = Some((pos.x as f64 / scale).round() as i32);
                    p.overlay_y = Some((pos.y as f64 / scale).round() as i32);
                    p.overlay_w = Some(lw);
                    p.overlay_h = Some(lh);
                }
                save_persisted_settings(d);
            }
        }
    }
}

#[tauri::command]
fn toggle_overlay(app: tauri::AppHandle) -> Result<bool, String> {
    let win = app
        .get_webview_window("overlay")
        .ok_or_else(|| "overlay window missing".to_string())?;
    let visible = win.is_visible().map_err(|e| e.to_string())?;
    if visible {
        win.hide().map_err(|e| e.to_string())?;
        Ok(false)
    } else {
        win.show().map_err(|e| e.to_string())?;
        let _ = win.set_always_on_top(true);
        Ok(true)
    }
}

#[tauri::command]
fn set_overlay_visible(app: tauri::AppHandle, visible: bool) -> Result<bool, String> {
    let win = app
        .get_webview_window("overlay")
        .ok_or_else(|| "overlay window missing".to_string())?;
    if visible {
        win.show().map_err(|e| e.to_string())?;
        let _ = win.set_always_on_top(true);
    } else {
        win.hide().map_err(|e| e.to_string())?;
    }
    Ok(visible)
}

#[tauri::command]
fn set_overlay_style_geometry(app: tauri::AppHandle, style: String) -> Result<bool, String> {
    let win = app
        .get_webview_window("overlay")
        .ok_or_else(|| "overlay window missing".to_string())?;
    position_overlay_for_style(&win, &style);
    if let Some(lock_st) = app.try_state::<OverlayLockState>() {
        persist_overlay_window_geometry(&win, &lock_st);
    }
    Ok(true)
}

#[tauri::command]
fn get_overlay_bounds(app: tauri::AppHandle) -> Result<serde_json::Value, String> {
    let win = app
        .get_webview_window("overlay")
        .ok_or_else(|| "overlay window missing".to_string())?;
    let pos = win.outer_position().map_err(|e| e.to_string())?;
    let sz = win.outer_size().map_err(|e| e.to_string())?;
    let scale = win.scale_factor().map_err(|e| e.to_string())?;
    Ok(serde_json::json!({
        "x": (pos.x as f64 / scale).round(),
        "y": (pos.y as f64 / scale).round(),
        "w": (sz.width as f64 / scale).round(),
        "h": (sz.height as f64 / scale).round(),
    }))
}

#[tauri::command]
fn set_overlay_bounds(
    app: tauri::AppHandle,
    x: f64,
    y: f64,
    w: f64,
    h: f64,
    save: Option<bool>,
) -> Result<bool, String> {
    let win = app
        .get_webview_window("overlay")
        .ok_or_else(|| "overlay window missing".to_string())?;
    let mut cw = w.clamp(360.0, 1800.0);
    let mut ch = h.clamp(110.0, 1000.0);
    let mut cx = x;
    let mut cy = y;
    if let Ok(Some(mon)) = win.current_monitor().or_else(|_| win.primary_monitor()) {
        let scale = mon.scale_factor();
        let mw = mon.size().width as f64 / scale;
        let mh = mon.size().height as f64 / scale;
        let mx = mon.position().x as f64 / scale;
        let my = mon.position().y as f64 / scale;
        cw = cw.min((mw - 12.0).max(360.0));
        ch = ch.min((mh - 24.0).max(110.0));
        cx = cx.clamp(mx - cw + 120.0, mx + mw - 120.0);
        cy = cy.clamp(my, my + (mh - 48.0).max(0.0));
    }
    let _ = win.set_size(LogicalSize::new(cw, ch));
    let _ = win.set_position(LogicalPosition::new(cx, cy));
    if save.unwrap_or(false) {
        if let Some(lock_st) = app.try_state::<OverlayLockState>() {
            if let Ok(guard) = lock_st.daemon.lock() {
                if let Some(d) = guard.as_ref() {
                    {
                        let mut p = d.overlay_prefs.lock();
                        p.overlay_x = Some(cx.round() as i32);
                        p.overlay_y = Some(cy.round() as i32);
                        p.overlay_w = Some(cw.round() as u32);
                        p.overlay_h = Some(ch.round() as u32);
                    }
                    save_persisted_settings(d);
                }
            }
        }
    }
    Ok(true)
}

#[tauri::command]
fn reset_overlay_position(app: tauri::AppHandle) -> Result<bool, String> {
    let mut style = "cinema".to_string();
    if let Some(lock_st) = app.try_state::<OverlayLockState>() {
        if let Ok(guard) = lock_st.daemon.lock() {
            if let Some(d) = guard.as_ref() {
                {
                    let mut p = d.overlay_prefs.lock();
                    p.overlay_x = None;
                    p.overlay_y = None;
                    p.overlay_w = None;
                    p.overlay_h = None;
                    style = p.overlay_style.clone();
                }
                save_persisted_settings(d);
            }
        }
    }
    let win = app
        .get_webview_window("overlay")
        .ok_or_else(|| "overlay window missing".to_string())?;
    position_overlay_for_style(&win, &style);
    Ok(true)
}

#[tauri::command]
fn set_overlay_clickthrough(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
    if let Some(lock_st) = app.try_state::<OverlayLockState>() {
        lock_st.locked.store(enabled, Ordering::SeqCst);
        if let Ok(guard) = lock_st.daemon.lock() {
            if let Some(d) = guard.as_ref() {
                d.overlay_prefs.lock().click_through = enabled;
                save_persisted_settings(d);
            }
        }
    }
    let win = app
        .get_webview_window("overlay")
        .ok_or_else(|| "overlay window missing".to_string())?;
    win.set_ignore_cursor_events(enabled)
        .map_err(|e| e.to_string())?;
    Ok(enabled)
}

pub fn run() {
    // Enforce single desktop instance via Win32 Named Mutex (prevents port 8787 collisions)
    let _single_instance = match engine_native_win::SingleInstanceGuard::acquire("Local\\SeaVoiceDesktopSingleInstance") {
        Some(g) => g,
        None => {
            eprintln!("SeaVoice is already running.");
            return;
        }
    };

    let lock_flag = Arc::new(AtomicBool::new(false));
    let shutting_down_flag = Arc::new(AtomicBool::new(false));

    let app = tauri::Builder::default()
        .manage(OverlayLockState {
            locked: lock_flag.clone(),
            is_shutting_down: shutting_down_flag.clone(),
            frontend_ready: Arc::new(AtomicBool::new(false)),
            exit_prompt_native_open: Arc::new(AtomicBool::new(false)),
            daemon: Mutex::new(None),
            _movie_hotkeys: Mutex::new(None),
        })
        .setup(move |app| {
            // 1. Spawn embedded SeaVoice Rust Engine Daemon (persistent SQLite + settings + DPAPI Vault)
            let data_dir = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("SeaVoice");
            let db_path = data_dir.join("seavoice.db");
            let app_for_daemon = app.handle().clone();
            tauri::async_runtime::spawn(async move {
                match DaemonState::new(Some(db_path), false) {
                    Ok(state) => {
                        if let Some(lock_st) = app_for_daemon.try_state::<OverlayLockState>() {
                            lock_st
                                .locked
                                .store(state.overlay_prefs.lock().click_through, Ordering::SeqCst);
                            if let Ok(mut g) = lock_st.daemon.lock() {
                                *g = Some(state.clone());
                            }
                        }
                        if let Some(ov) = app_for_daemon.get_webview_window("overlay") {
                            restore_overlay_geometry(&ov, &state);
                        }
                        let addr: SocketAddr = "127.0.0.1:8787".parse().unwrap();
                        tracing::info!(%addr, "SeaVoice embedded daemon starting");
                        engine_daemon::install_panic_hook(&state);
                        if let Err(e) = serve(addr, state.clone()).await {
                            state.log_event(
                                "error",
                                "daemon",
                                format!("Embedded daemon server stopped: {e}"),
                                None,
                                Some("Check if another SeaVoice process is using port 8787.".into()),
                            );
                            tracing::error!("Embedded SeaVoice daemon exited with error: {e}");
                        }
                    }
                    Err(e) => {
                        tracing::error!("Failed to initialize embedded SeaVoice daemon: {e}");
                    }
                }
            });

            // Intercept main window Close (×): ask for confirmation, then shut down every
            // background process, capture, overlay, download, and model cleanly.
            if let Some(main_win) = app.get_webview_window("main") {
                let app_for_close = app.handle().clone();
                let sd_for_close = shutting_down_flag.clone();
                main_win.on_window_event(move |ev| {
                    if let WindowEvent::CloseRequested { api, .. } = ev {
                        if sd_for_close.load(Ordering::SeqCst) {
                            return;
                        }
                        api.prevent_close();
                        trigger_exit_confirmation(&app_for_close);
                    }
                });
            }

            // Position overlay cleanly at bottom-center on startup & persist user drag/resize
            // with trailing save so the final move/resize position is never lost.
            if let Some(ov) = app.get_webview_window("overlay") {
                position_overlay_for_style(&ov, "cinema");
                let app_for_geom = app.handle().clone();
                let save_scheduled = Arc::new(AtomicBool::new(false));
                ov.on_window_event(move |ev| {
                    if matches!(ev, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
                        if save_scheduled
                            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                            .is_err()
                        {
                            return;
                        }
                        let app_t = app_for_geom.clone();
                        let flag = save_scheduled.clone();
                        tauri::async_runtime::spawn(async move {
                            tokio::time::sleep(Duration::from_millis(320)).await;
                            flag.store(false, Ordering::SeqCst);
                            if let (Some(win), Some(lock_st)) = (
                                app_t.get_webview_window("overlay"),
                                app_t.try_state::<OverlayLockState>(),
                            ) {
                                persist_overlay_window_geometry(&win, &lock_st);
                            }
                        });
                    }
                });
            }

            // Global Windows Movie Subtitles Hotkeys (Ctrl+Alt+P/L/H/M/C)
            let app_for_hk = app.handle().clone();
            let movie_hk = LiveMovieHotkeysHandle::start(Arc::new(move |action| {
                let app_h = app_for_hk.clone();
                match action {
                    LiveMovieHotkeyAction::ToggleOverlay => {
                        let _ = toggle_overlay(app_h);
                    }
                    LiveMovieHotkeyAction::ToggleLock => {
                        if let Some(lock_st) = app_h.try_state::<OverlayLockState>() {
                            let next = !lock_st.locked.load(Ordering::Relaxed);
                            let _ = set_overlay_clickthrough(app_h, next);
                        }
                    }
                    LiveMovieHotkeyAction::ToggleStyle => {
                        if let Some(lock_st) = app_h.try_state::<OverlayLockState>() {
                            let mut next_style = "cinema".to_string();
                            if let Ok(guard) = lock_st.daemon.lock() {
                                if let Some(d) = guard.as_ref() {
                                    {
                                        let mut p = d.overlay_prefs.lock();
                                        p.overlay_style = if p.overlay_style == "cinema" {
                                            "stream".into()
                                        } else {
                                            "cinema".into()
                                        };
                                        next_style = p.overlay_style.clone();
                                    }
                                    save_persisted_settings(d);
                                }
                            }
                            let _ = set_overlay_style_geometry(app_h, next_style);
                        }
                    }
                    LiveMovieHotkeyAction::TogglePause => {
                        if let Some(lock_st) = app_h.try_state::<OverlayLockState>() {
                            if let Ok(guard) = lock_st.daemon.lock() {
                                if let Some(d) = guard.as_ref() {
                                    let _ = toggle_live_capture_quick(d);
                                }
                            }
                        }
                    }
                    LiveMovieHotkeyAction::ClearSubtitles => {
                        if let Some(lock_st) = app_h.try_state::<OverlayLockState>() {
                            if let Ok(guard) = lock_st.daemon.lock() {
                                if let Some(d) = guard.as_ref() {
                                    clear_live_subtitles(d);
                                }
                            }
                        }
                    }
                }
            }));
            if let Some(lock_st) = app.try_state::<OverlayLockState>() {
                if let Ok(mut g) = lock_st._movie_hotkeys.lock() {
                    *g = Some(movie_hk);
                }
            }

            // Smart click-through watcher: when locked, subtitle area passes clicks through to movies,
            // while hovering the top control strip (~44px) temporarily allows clicking "Locked" to unlock!
            let app_for_watch = app.handle().clone();
            let watch_lock = lock_flag.clone();
            let watch_sd = shutting_down_flag.clone();
            tauri::async_runtime::spawn(async move {
                let mut currently_ignoring = false;
                loop {
                    tokio::time::sleep(Duration::from_millis(70)).await;
                    if watch_sd.load(Ordering::Relaxed) {
                        break;
                    }
                    let is_locked = watch_lock.load(Ordering::Relaxed);
                    let Some(win) = app_for_watch.get_webview_window("overlay") else {
                        continue;
                    };
                    if !is_locked {
                        if currently_ignoring {
                            let _ = win.set_ignore_cursor_events(false);
                            currently_ignoring = false;
                        }
                        continue;
                    }
                    if !win.is_visible().unwrap_or(false) {
                        continue;
                    }
                    let mut over_top_bar = false;
                    if let (Ok(cursor), Ok(pos), Ok(size), Ok(scale)) = (
                        app_for_watch.cursor_position(),
                        win.outer_position(),
                        win.outer_size(),
                        win.scale_factor(),
                    ) {
                        let bar_h = 54.0 * scale;
                        let x0 = pos.x as f64;
                        let y0 = pos.y as f64;
                        let x1 = x0 + size.width as f64;
                        let y1 = y0 + bar_h;
                        over_top_bar = cursor.x >= x0 && cursor.x <= x1 && cursor.y >= y0 && cursor.y <= y1;
                    }
                    let want_ignore = !over_top_bar;
                    if want_ignore != currently_ignoring {
                        let _ = win.set_ignore_cursor_events(want_ignore);
                        currently_ignoring = want_ignore;
                    }
                }
            });

            // 2. Native Windows System Tray (Show / Toggle Glass Overlay / Unlock Click-Through / Quit)
            let show_i = MenuItem::with_id(app, "show", "Show SeaVoice", true, None::<&str>)?;
            let overlay_i = MenuItem::with_id(app, "overlay", "Toggle Movie Glass Overlay", true, None::<&str>)?;
            let unlock_i = MenuItem::with_id(app, "unlock_overlay", "Unlock Overlay Click-Through", true, None::<&str>)?;
            let reset_i = MenuItem::with_id(app, "reset_overlay", "Reset Overlay Position", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Quit SeaVoice", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &overlay_i, &unlock_i, &reset_i, &quit_i])?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("SeaVoice — Real-Time Live Translate & Movie Glass Subtitles")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "show" => {
                        if let Some(w) = app.get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                    "overlay" => {
                        let _ = toggle_overlay(app.clone());
                    }
                    "unlock_overlay" => {
                        let _ = set_overlay_clickthrough(app.clone(), false);
                    }
                    "reset_overlay" => {
                        let _ = reset_overlay_position(app.clone());
                    }
                    "quit" => {
                        trigger_exit_confirmation(app);
                    }
                    _ => {}
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        if let Some(w) = tray.app_handle().get_webview_window("main") {
                            let _ = w.show();
                            let _ = w.unminimize();
                            let _ = w.set_focus();
                        }
                    }
                });

            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let _ = tray_builder.build(app);

            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_daemon_url,
            get_daemon_token,
            open_external_url,
            toggle_overlay,
            set_overlay_visible,
            set_overlay_style_geometry,
            get_overlay_bounds,
            set_overlay_bounds,
            reset_overlay_position,
            set_overlay_clickthrough,
            mark_exit_handler_ready,
            get_shutdown_summary,
            quit_app_completely
        ])
        .build(tauri::generate_context!())
        .expect("error while building SeaVoice Tauri application");

    app.run(|app_handle, event| {
        if let tauri::RunEvent::Exit = event {
            // Final idempotent safety net for OS shutdown / Alt+F4 / external exit.
            shutdown_daemon_resources_sync(app_handle);
        }
    });
}
