//! Persistent atomic settings.json (`pipeline_cfg` + `worker_cfg` + overlay prefs).
//! The Dictate / Dubbing / Meetings / OCR feature engines that used to live
//! here were removed in the v0.2.0 live-only focus cut.

use serde::{Deserialize, Serialize};
use std::path::Path;

use crate::pipeline::PipelineConfig;
use crate::worker_supervisor::WorkerRuntimeConfig;
use crate::{DaemonState, OverlayPrefs};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PersistedSettings {
    pub pipeline: PipelineConfig,
    pub worker: WorkerRuntimeConfig,
    #[serde(default)]
    pub overlay: OverlayPrefs,
}

pub fn load_persisted_settings(data_dir: &Path) -> Option<PersistedSettings> {
    let p = data_dir.join("settings.json");
    let raw = std::fs::read_to_string(p).ok()?;
    serde_json::from_str(&raw).ok()
}

pub fn save_persisted_settings(state: &DaemonState) {
    let settings = PersistedSettings {
        pipeline: state.pipeline_cfg.lock().clone(),
        worker: state.worker_cfg.lock().clone(),
        overlay: state.overlay_prefs.lock().clone(),
    };
    let p = state.data_dir.join("settings.json");
    if let Some(parent) = p.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let tmp = p.with_extension("json.tmp");
    if let Ok(text) = serde_json::to_string_pretty(&settings) {
        if std::fs::write(&tmp, text).is_ok() {
            let _ = std::fs::rename(&tmp, &p);
        }
    }
}
