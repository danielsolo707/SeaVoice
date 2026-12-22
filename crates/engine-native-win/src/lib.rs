//! Native OS integration primitives for SeaVoice:
//! - App-Aware rule matching (Discord, VS Code, Zoom/Meet, VLC/YouTube/Games)
//! - Diff-throttled Screen OCR frame deduplication (Translumo pattern)
//! - Clean SingleInstance lock guard

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppAwareRule {
    pub id: String,
    pub app_match: String,
    pub workspace: String,
    pub target_lang: String,
    pub prompt_preset: String,
    pub translate_on_paste: bool,
}

pub fn default_app_rules() -> Vec<AppAwareRule> {
    vec![
        AppAwareRule {
            id: "coding".into(),
            app_match: "code.exe|cursor.exe|windowsterminal.exe".into(),
            workspace: "dictate".into(),
            target_lang: "en".into(),
            prompt_preset: "technical".into(),
            translate_on_paste: true,
        },
        AppAwareRule {
            id: "meetings".into(),
            app_match: "zoom|teams|meet".into(),
            workspace: "meetings".into(),
            target_lang: "fa".into(),
            prompt_preset: "meeting".into(),
            translate_on_paste: false,
        },
        AppAwareRule {
            id: "anime-media".into(),
            app_match: "vlc.exe|mpv.exe|crunchyroll|youtube".into(),
            workspace: "live".into(),
            target_lang: "fa".into(),
            prompt_preset: "anime".into(),
            translate_on_paste: false,
        },
        AppAwareRule {
            id: "gaming-chat".into(),
            app_match: "discord.exe|steam".into(),
            workspace: "live".into(),
            target_lang: "fa".into(),
            prompt_preset: "esports".into(),
            translate_on_paste: true,
        },
    ]
}

pub fn match_app_rule<'a>(
    process_or_title: &str,
    rules: &'a [AppAwareRule],
) -> Option<&'a AppAwareRule> {
    let needle = process_or_title.to_lowercase();
    rules.iter().find(|rule| {
        rule.app_match
            .split('|')
            .map(|p| p.trim().to_lowercase())
            .any(|part| !part.is_empty() && needle.contains(&part))
    })
}

/// Diff-throttled OCR guard: skips redundant OCR passes when the captured screen region is unchanged.
#[derive(Default)]
pub struct OcrFrameGate {
    last_hash: Option<String>,
}

impl OcrFrameGate {
    pub fn should_run_ocr(&mut self, frame_bytes: &[u8]) -> bool {
        let mut hasher = Sha256::new();
        hasher.update(frame_bytes);
        let digest = hex::encode(hasher.finalize());
        if self.last_hash.as_deref() == Some(digest.as_str()) {
            return false;
        }
        self.last_hash = Some(digest);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn app_aware_matcher_selects_expected_presets() {
        let rules = default_app_rules();
        let m1 = match_app_rule("Code.exe - SeaVoice", &rules).unwrap();
        assert_eq!(m1.prompt_preset, "technical");
        assert!(m1.translate_on_paste);

        let m2 = match_app_rule("Zoom Workplace", &rules).unwrap();
        assert_eq!(m2.workspace, "meetings");
    }

    #[test]
    fn ocr_frame_gate_deduplicates_identical_frames() {
        let mut gate = OcrFrameGate::default();
        assert!(gate.should_run_ocr(b"frame-A"));
        assert!(!gate.should_run_ocr(b"frame-A"));
        assert!(gate.should_run_ocr(b"frame-B"));
    }
}
