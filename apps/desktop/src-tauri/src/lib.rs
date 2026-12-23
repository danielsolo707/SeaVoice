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
use std::time::{Duration, Instant};
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    LogicalPosition, LogicalSize, Manager, WindowEvent,
};

struct OverlayLockState {
    locked: Arc<AtomicBool>,
    daemon: Mutex<Option<Arc<DaemonState>>>,
    last_geom_save: Mutex<Instant>,
    _movie_hotkeys: Mutex<Option<LiveMovieHotkeysHandle>>,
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
            cw = cw.min(mw - 16.0);
            ch = ch.min(mh - 32.0);
            cx = cx.clamp(mx, mx + (mw - cw).max(0.0));
            cy = cy.clamp(my, my + (mh - ch).max(0.0));
        }
        let _ = win.set_size(LogicalSize::new(cw, ch));
        let _ = win.set_position(LogicalPosition::new(cx, cy));
    } else {
        position_overlay_for_style(win, &prefs.overlay_style);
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

    tauri::Builder::default()
        .manage(OverlayLockState {
            locked: lock_flag.clone(),
            daemon: Mutex::new(None),
            last_geom_save: Mutex::new(Instant::now() - Duration::from_secs(10)),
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
                        let _ = serve(addr, state).await;
                    }
                    Err(e) => {
                        tracing::error!("Failed to initialize embedded SeaVoice daemon: {e}");
                    }
                }
            });

            // Position overlay cleanly at bottom-center on startup & persist user drag/resize
            if let Some(ov) = app.get_webview_window("overlay") {
                position_overlay_for_style(&ov, "cinema");
                let app_for_geom = app.handle().clone();
                ov.on_window_event(move |ev| {
                    if matches!(ev, WindowEvent::Moved(_) | WindowEvent::Resized(_)) {
                        let Some(lock_st) = app_for_geom.try_state::<OverlayLockState>() else {
                            return;
                        };
                        {
                            let Ok(mut last) = lock_st.last_geom_save.lock() else {
                                return;
                            };
                            if last.elapsed() < Duration::from_millis(650) {
                                return;
                            }
                            *last = Instant::now();
                        }
                        let Some(win) = app_for_geom.get_webview_window("overlay") else {
                            return;
                        };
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
                                    {
                                        let mut p = d.overlay_prefs.lock();
                                        p.overlay_x = Some((pos.x as f64 / scale).round() as i32);
                                        p.overlay_y = Some((pos.y as f64 / scale).round() as i32);
                                        p.overlay_w = Some((sz.width as f64 / scale).round() as u32);
                                        p.overlay_h = Some((sz.height as f64 / scale).round() as u32);
                                    }
                                    save_persisted_settings(d);
                                }
                            }
                        }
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
            tauri::async_runtime::spawn(async move {
                let mut currently_ignoring = false;
                loop {
                    tokio::time::sleep(Duration::from_millis(70)).await;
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
                        let bar_h = 46.0 * scale;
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
                        app.exit(0);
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
            toggle_overlay,
            set_overlay_visible,
            set_overlay_style_geometry,
            reset_overlay_position,
            set_overlay_clickthrough
        ])
        .run(tauri::generate_context!())
        .expect("error while running SeaVoice Tauri application");
}
