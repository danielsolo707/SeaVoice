//! Live End-to-End Audio Pipeline:
//! Captured WASAPI 16kHz PCM -> In-Memory WAV -> 3-Tier ASR (Groq/OpenAI/Deepgram/Local Worker)
//! -> Dual-Channel Echo Guard -> OpenCode Translator + Fallback -> SQLite FTS5 + SSE Overlay/OBS
//! (+ Optional Dictate-Paste at active cursor!)

use base64::Engine;
use engine_audio::CapturedSegment;
use engine_core::{
    detokenize, is_likely_mic_echo, redact_secrets, tokenize, HypothesisBuffer, MeetingTurn,
    SpeakerChannel,
};
use engine_native_win::{paste_text_at_cursor, SecureVault};
use reqwest::multipart;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PipelineConfig {
    pub asr_tier: String, // "local" | "cloud-api" | "cloud-gpu"
    pub asr_provider_id: String,
    pub asr_model: String,
    pub asr_language: String,
    pub translation_tier: String,
    pub translation_provider_id: String,
    pub translation_model: String,
    pub fallback_provider_id: Option<String>,
    pub fallback_model: Option<String>,
    pub target_language: String,
    pub vocabulary: String,
    pub worker_url: String,
    pub dictate_paste_on_you: bool,
}

impl Default for PipelineConfig {
    fn default() -> Self {
        Self {
            asr_tier: "cloud-api".into(),
            asr_provider_id: "groq".into(),
            asr_model: "whisper-large-v3-turbo".into(),
            asr_language: "auto".into(),
            translation_tier: "cloud-api".into(),
            translation_provider_id: "deepseek".into(),
            translation_model: "deepseek-flash".into(),
            fallback_provider_id: Some("openrouter".into()),
            fallback_model: Some("google/gemini-2.5-flash".into()),
            target_language: "fa".into(),
            vocabulary: "SeaVoice, Sea Glass, MuseTalk, LatentSync, OmniVoice, OpenCode".into(),
            worker_url: "http://127.0.0.1:8890".into(),
            dictate_paste_on_you: false,
        }
    }
}

/// Encode mono f32 [-1.0, 1.0] PCM into a standard 44-byte RIFF/WAVE 16-bit PCM payload in memory.
pub fn encode_wav_16k_mono(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let riff_size = 36 + data_bytes;
    let byte_rate = sample_rate * 2;
    let mut out = Vec::with_capacity(44 + data_bytes as usize);

    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes()); // PCM chunk size
    out.extend_from_slice(&1u16.to_le_bytes()); // PCM format
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes()); // block align
    out.extend_from_slice(&16u16.to_le_bytes()); // bits per sample
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes.to_le_bytes());

    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let i16_val = (clamped * 32767.0).round() as i16;
        out.extend_from_slice(&i16_val.to_le_bytes());
    }
    out
}

#[derive(Debug, Clone)]
pub struct AsrTranscription {
    pub text: String,
    pub language: String,
}

fn default_asr_base_url(provider_id: &str) -> &'static str {
    match provider_id {
        "openai" => "https://api.openai.com/v1",
        "groq" => "https://api.groq.com/openai/v1",
        "fireworks" => "https://api.fireworks.ai/inference/v1",
        "deepinfra" => "https://api.deepinfra.com/v1/openai",
        "deepgram" => "https://api.deepgram.com/v1",
        _ => "http://127.0.0.1:8890",
    }
}

/// Dispatch WAV audio to configured 3-Tier ASR (Cloud API: Groq/OpenAI/Deepgram, Local, or Cloud GPU Worker).
pub async fn transcribe_wav_bytes(
    http: &reqwest::Client,
    vault: &SecureVault,
    cfg: &PipelineConfig,
    wav_bytes: Vec<u8>,
    override_base_url: Option<&str>,
    worker_token: Option<&str>,
) -> Result<AsrTranscription, String> {
    if cfg.asr_tier == "local" || cfg.asr_tier == "cloud-gpu" {
        let base = override_base_url
            .unwrap_or(&cfg.worker_url)
            .trim_end_matches('/');
        let b64 = base64::engine::general_purpose::STANDARD.encode(&wav_bytes);
        let mut req = http.post(format!("{base}/jobs")).json(&json!({
            "kind": "asr",
            "modelId": cfg.asr_model,
            "params": {
                "audio_wav_b64": b64,
                "language": cfg.asr_language,
                "prompt": cfg.vocabulary,
            }
        }));
        if let Some(tok) = worker_token.filter(|t| !t.is_empty()) {
            req = req.bearer_auth(tok);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| redact_secrets(&e.to_string()))?;
        if !resp.status().is_success() {
            return Err(format!("Worker ASR HTTP {}", resp.status()));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let text = v["outputs"]["text"].as_str().unwrap_or("").trim().to_string();
        let lang = v["outputs"]["language"]
            .as_str()
            .unwrap_or(&cfg.asr_language)
            .to_string();
        return Ok(AsrTranscription { text, language: lang });
    }

    let stored = vault.get_provider(&cfg.asr_provider_id).ok().flatten();
    let api_key = stored.as_ref().map(|c| c.api_key.clone()).unwrap_or_default();
    let base = override_base_url
        .map(String::from)
        .or_else(|| stored.as_ref().and_then(|c| c.base_url.clone()))
        .unwrap_or_else(|| default_asr_base_url(&cfg.asr_provider_id).to_string());
    let base = base.trim_end_matches('/');

    // Deepgram raw WAV endpoint
    if cfg.asr_provider_id == "deepgram" {
        let mut url = format!("{base}/listen?model={}&smart_format=true", cfg.asr_model);
        if cfg.asr_language != "auto" && !cfg.asr_language.is_empty() {
            url.push_str(&format!("&language={}", cfg.asr_language));
        } else {
            url.push_str("&detect_language=true");
        }
        let resp = http
            .post(&url)
            .header("Authorization", format!("Token {api_key}"))
            .header("Content-Type", "audio/wav")
            .body(wav_bytes)
            .send()
            .await
            .map_err(|e| redact_secrets(&e.to_string()))?;
        if !resp.status().is_success() {
            let status = resp.status();
            let body = resp.text().await.unwrap_or_default();
            return Err(format!("Deepgram HTTP {status}: {}", redact_secrets(&body)));
        }
        let v: Value = resp.json().await.map_err(|e| e.to_string())?;
        let text = v["results"]["channels"][0]["alternatives"][0]["transcript"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_string();
        let lang = v["results"]["channels"][0]["detected_language"]
            .as_str()
            .unwrap_or(&cfg.asr_language)
            .to_string();
        return Ok(AsrTranscription { text, language: lang });
    }

    // OpenAI / Groq / Fireworks / DeepInfra / Compatible multipart /audio/transcriptions
    let part = multipart::Part::bytes(wav_bytes)
        .file_name("segment.wav")
        .mime_str("audio/wav")
        .map_err(|e| e.to_string())?;
    let mut form = multipart::Form::new()
        .part("file", part)
        .text("model", cfg.asr_model.clone())
        .text("response_format", "verbose_json");
    if cfg.asr_language != "auto" && !cfg.asr_language.is_empty() {
        form = form.text("language", cfg.asr_language.clone());
    }
    if !cfg.vocabulary.trim().is_empty() {
        form = form.text("prompt", cfg.vocabulary.clone());
    }

    let mut req = http.post(format!("{base}/audio/transcriptions")).multipart(form);
    if !api_key.is_empty() {
        req = req.bearer_auth(&api_key);
    }
    let resp = req
        .send()
        .await
        .map_err(|e| redact_secrets(&e.to_string()))?;
    if !resp.status().is_success() {
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        return Err(format!("ASR HTTP {status}: {}", redact_secrets(&body)));
    }
    let v: Value = resp.json().await.map_err(|e| e.to_string())?;
    let text = v["text"].as_str().unwrap_or("").trim().to_string();
    let lang = v["language"]
        .as_str()
        .unwrap_or(&cfg.asr_language)
        .to_string();
    Ok(AsrTranscription { text, language: lang })
}

/// Process one captured audio segment through Echo Guard -> ASR -> Translation -> Optional Dictate Paste.
pub async fn process_captured_segment(
    state: &crate::DaemonState,
    seg: CapturedSegment,
    recent_them: &mut Vec<MeetingTurn>,
    hyp_them: &mut HypothesisBuffer,
    hyp_you: &mut HypothesisBuffer,
) {
    let cfg = state.pipeline_cfg.lock().clone();
    let wav = encode_wav_16k_mono(&seg.samples, seg.sample_rate);
    let stored_token = state.worker_cfg.lock().auth_token.clone();
    let asr = match transcribe_wav_bytes(
        &state.http,
        &state.vault,
        &cfg,
        wav,
        None,
        if stored_token.is_empty() { None } else { Some(stored_token.as_str()) },
    )
    .await
    {
        Ok(res) if !res.text.is_empty() => {
            *state.last_pipeline_error.lock() = None;
            res
        }
        Ok(_) => return,
        Err(e) => {
            let msg = format!("ASR ({}/{}) error: {e}", cfg.asr_tier, cfg.asr_provider_id);
            *state.last_pipeline_error.lock() = Some(msg.clone());
            tracing::debug!("{msg}");
            return;
        }
    };

    let hyp = match seg.channel {
        SpeakerChannel::Them => hyp_them,
        SpeakerChannel::You => hyp_you,
    };
    let speaker = match seg.channel {
        SpeakerChannel::You => "you",
        SpeakerChannel::Them => "them",
    };

    if seg.partial {
        let tokens = tokenize(&asr.text);
        let _ = hyp.insert(&tokens);
        let stable = hyp.confirmed_text();
        let display_orig = if stable.is_empty() { asr.text.clone() } else { stable };
        state.record_and_broadcast(crate::LiveSubtitleLine {
            id: seg.utterance_id,
            speaker: speaker.into(),
            original: display_orig.clone(),
            translation: display_orig,
            lang: asr.language,
            partial: true,
        });
        return;
    }

    let tokens = tokenize(&asr.text);
    let _ = hyp.insert(&tokens);
    let _ = hyp.flush();
    let finalized_text = {
        let confirmed = hyp.confirmed_text();
        hyp.reset();
        if confirmed.trim().is_empty() {
            asr.text
        } else {
            let clean = detokenize(&tokenize(&confirmed));
            if clean.len() + 4 < asr.text.len() {
                asr.text
            } else {
                clean
            }
        }
    };

    let now = crate::unix_now();
    if seg.channel == SpeakerChannel::You && is_likely_mic_echo(&finalized_text, now, recent_them, 2.5) {
        tracing::debug!("Echo guard suppressed mic bleed: {}", finalized_text);
        return;
    }

    let mut eff_target = cfg.target_language.clone();
    let mut eff_vocab = cfg.vocabulary.clone();
    if cfg.dictate_paste_on_you && seg.channel == SpeakerChannel::You {
        let rules = state.app_rules.lock().clone();
        let fg = engine_native_win::get_foreground_window_info(&rules);
        if let Some(rule) = fg.matched_rule {
            if !rule.target_lang.is_empty() && rule.target_lang != "same" {
                eff_target = rule.target_lang;
            }
            if !rule.prompt_preset.is_empty() {
                eff_vocab = format!("{eff_vocab} | AppTone({}): {}", fg.process_name, rule.prompt_preset);
            }
        }
    }

    let same_lang = !eff_target.is_empty()
        && asr.language.to_lowercase().starts_with(&eff_target.to_lowercase());

    let translated = if same_lang {
        finalized_text.clone()
    } else {
        let primary_req = crate::TranslateApiReq {
            provider_id: cfg.translation_provider_id.clone(),
            model: Some(cfg.translation_model.clone()),
            base_url: None,
            api_key: None,
            text: finalized_text.clone(),
            source_lang: Some(asr.language.clone()),
            target_lang: eff_target,
            glossary: Some(eff_vocab),
            publish: Some(false),
        };
        match crate::execute_translation(state, &primary_req).await {
            Ok(tr) if !tr.is_empty() => tr,
            Err(primary_err) => {
                if let Some(fb_id) = cfg.fallback_provider_id.clone() {
                    let fb_req = crate::TranslateApiReq {
                        provider_id: fb_id,
                        model: cfg.fallback_model.clone(),
                        ..primary_req
                    };
                    match crate::execute_translation(state, &fb_req).await {
                        Ok(tr) if !tr.is_empty() => tr,
                        _ => {
                            *state.last_pipeline_error.lock() = Some(format!(
                                "Translation ({}) failed: {primary_err}",
                                cfg.translation_provider_id
                            ));
                            finalized_text.clone()
                        }
                    }
                } else {
                    *state.last_pipeline_error.lock() = Some(format!(
                        "Translation ({}) failed: {primary_err}",
                        cfg.translation_provider_id
                    ));
                    finalized_text.clone()
                }
            }
            Ok(_) => finalized_text.clone(),
        }
    };

    if seg.channel == SpeakerChannel::Them {
        recent_them.push(MeetingTurn {
            channel: SpeakerChannel::Them,
            ts_sec: now,
            text: finalized_text.clone(),
            translation: Some(translated.clone()),
        });
        if recent_them.len() > 20 {
            recent_them.remove(0);
        }
    }

    let line = crate::LiveSubtitleLine {
        id: seg.utterance_id,
        speaker: speaker.into(),
        original: finalized_text,
        translation: translated.clone(),
        lang: asr.language,
        partial: false,
    };

    state.record_and_broadcast(line);

    if cfg.dictate_paste_on_you && seg.channel == SpeakerChannel::You {
        let _ = paste_text_at_cursor(&translated);
    }
}
