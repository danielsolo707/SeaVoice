use engine_daemon::{serve, DaemonState};
use std::net::SocketAddr;
use std::path::PathBuf;
use tauri::Manager;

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
    tauri::Builder::default()
        .setup(|_app| {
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
