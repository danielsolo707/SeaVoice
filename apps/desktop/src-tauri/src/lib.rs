use engine_daemon::{serve, DaemonState};
use std::net::SocketAddr;
use std::path::PathBuf;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    Manager,
};

#[tauri::command]
fn get_daemon_url() -> String {
    "http://127.0.0.1:8787".to_string()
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
        Ok(true)
    }
}

#[tauri::command]
fn set_overlay_clickthrough(app: tauri::AppHandle, enabled: bool) -> Result<bool, String> {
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

    tauri::Builder::default()
        .setup(|app| {
            // 1. Spawn embedded SeaVoice Rust Engine Daemon (persistent SQLite + settings + DPAPI Vault)
            let data_dir = std::env::var_os("LOCALAPPDATA")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."))
                .join("SeaVoice");
            let db_path = data_dir.join("seavoice.db");
            tauri::async_runtime::spawn(async move {
                match DaemonState::new(Some(db_path), false) {
                    Ok(state) => {
                        let addr: SocketAddr = "127.0.0.1:8787".parse().unwrap();
                        tracing::info!(%addr, "SeaVoice embedded daemon starting");
                        let _ = serve(addr, state).await;
                    }
                    Err(e) => {
                        tracing::error!("Failed to initialize embedded SeaVoice daemon: {e}");
                    }
                }
            });

            // 2. Native Windows System Tray (Show / Toggle Glass Overlay / Quit)
            let show_i = MenuItem::with_id(app, "show", "Show SeaVoice", true, None::<&str>)?;
            let overlay_i = MenuItem::with_id(app, "overlay", "Toggle Glass Overlay", true, None::<&str>)?;
            let quit_i = MenuItem::with_id(app, "quit", "Quit SeaVoice", true, None::<&str>)?;
            let menu = Menu::with_items(app, &[&show_i, &overlay_i, &quit_i])?;

            let mut tray_builder = TrayIconBuilder::new()
                .menu(&menu)
                .tooltip("SeaVoice — Live Translation, Dictation, Meetings, OCR & Dubbing")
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
            toggle_overlay,
            set_overlay_clickthrough
        ])
        .run(tauri::generate_context!())
        .expect("error while running SeaVoice Tauri application");
}
