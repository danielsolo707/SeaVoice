//! Low-latency Cloud WebSocket Streaming ASR (Deepgram Nova-3 + Soniox frame parsers).
//! Uses already-cached `tokio-tungstenite` + `tokio-rustls` + `webpki-roots` (zero new crates).

use crate::pipeline::AsrTranscription;
use engine_core::redact_and_truncate;
use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio_rustls::rustls::{pki_types::ServerName, ClientConfig, RootCertStore};
use tokio_rustls::TlsConnector;
use tokio_tungstenite::tungstenite::{
    client::IntoClientRequest, http::HeaderValue, Message,
};

/// Convert 16 kHz mono f32 [-1.0, 1.0] PCM into little-endian linear16 PCM bytes for WS streaming.
pub fn pcm_f32_to_i16_le(samples: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        let v = (s.clamp(-1.0, 1.0) * 32767.0).round() as i16;
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}

/// Build Deepgram Nova-3 WebSocket streaming URL.
pub fn deepgram_ws_url(base_url: &str, model: &str, language: &str, vocabulary: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        trimmed.to_string()
    };
    let mut url = format!(
        "{ws_base}/listen?model={model}&encoding=linear16&sample_rate=16000&channels=1&smart_format=true&interim_results=true"
    );
    if !language.is_empty() && language != "auto" {
        url.push_str(&format!("&language={language}"));
    }
    // Deepgram Nova-3 keyterm boosting (up to 12 concise terms).
    for term in vocabulary
        .split([',', ';', '\n'])
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.len() <= 40)
        .take(12)
    {
        let encoded = encode_query_component(term);
        url.push_str(&format!("&keyterm={encoded}"));
    }
    url
}

fn encode_query_component(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Parse one Deepgram streaming JSON message into `(text, language, is_final)`.
pub fn parse_deepgram_ws_frame(raw: &str) -> Option<(String, String, bool)> {
    let v: Value = serde_json::from_str(raw).ok()?;
    if v["type"].as_str() == Some("Metadata") {
        return None;
    }
    let alt = v["channel"]["alternatives"].get(0)?;
    let transcript = alt["transcript"].as_str()?.trim();
    if transcript.is_empty() {
        return None;
    }
    let is_final = v["is_final"].as_bool().unwrap_or(false)
        || v["speech_final"].as_bool().unwrap_or(false);
    let lang = alt["languages"]
        .get(0)
        .and_then(|x| x.as_str())
        .or_else(|| v["channel"]["detected_language"].as_str())
        .unwrap_or("auto")
        .to_string();
    Some((transcript.to_string(), lang, is_final))
}

/// Parse one Soniox real-time JSON frame into `(text, language, is_final)`.
pub fn parse_soniox_ws_frame(raw: &str) -> Option<(String, String, bool)> {
    let v: Value = serde_json::from_str(raw).ok()?;
    let tokens = v["tokens"].as_array()?;
    let mut text = String::new();
    let mut lang = String::new();
    let mut all_final = true;
    for tok in tokens {
        if let Some(t) = tok["text"].as_str() {
            text.push_str(t);
        }
        if lang.is_empty() {
            if let Some(l) = tok["language"].as_str().filter(|s| !s.is_empty()) {
                lang = l.to_string();
            }
        }
        if !tok["is_final"].as_bool().unwrap_or(false) {
            all_final = false;
        }
    }
    let clean = text.trim();
    if clean.is_empty() {
        return None;
    }
    Some((
        clean.to_string(),
        if lang.is_empty() { "auto".into() } else { lang },
        all_final,
    ))
}

fn parse_host_port(url: &str) -> Result<(bool, String, u16), String> {
    let (tls, rest) = if let Some(r) = url.strip_prefix("wss://") {
        (true, r)
    } else if let Some(r) = url.strip_prefix("ws://") {
        (false, r)
    } else {
        return Err("WebSocket URL must start with ws:// or wss://".into());
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let default_port = if tls { 443 } else { 80 };
    if let Some(v6) = authority.strip_prefix('[') {
        let (addr, tail) = v6
            .split_once(']')
            .ok_or_else(|| "Invalid IPv6 host in WebSocket URL".to_string())?;
        let port = tail
            .strip_prefix(':')
            .and_then(|p| p.parse::<u16>().ok())
            .unwrap_or(default_port);
        return Ok((tls, addr.to_string(), port));
    }
    if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().unwrap_or(default_port);
        Ok((tls, h.to_string(), port))
    } else {
        Ok((tls, authority.to_string(), default_port))
    }
}

/// Stream a 16 kHz mono PCM segment over WebSocket (ws:// or wss://) to Deepgram Nova-3,
/// emitting interim partial subtitles via `on_partial` and returning the merged final text.
pub async fn stream_deepgram_segment<F>(
    ws_url: &str,
    api_key: &str,
    pcm: &[f32],
    fallback_lang: &str,
    mut on_partial: F,
) -> Result<AsrTranscription, String>
where
    F: FnMut(String, String),
{
    let (use_tls, host, port) = parse_host_port(ws_url)?;
    let tcp = tokio::time::timeout(
        Duration::from_secs(6),
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    .map_err(|_| "Deepgram WS connect timeout".to_string())?
    .map_err(|e| format!("Deepgram WS TCP error: {}", redact_and_truncate(&e.to_string(), 512)))?;

    let mut req = ws_url
        .into_client_request()
        .map_err(|e| format!("Invalid Deepgram WS request: {e}"))?;
    if !api_key.is_empty() {
        let val = HeaderValue::from_str(&format!("Token {api_key}"))
            .map_err(|_| "Invalid API key header".to_string())?;
        req.headers_mut().insert("Authorization", val);
    }

    if use_tls {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_cfg = ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS protocol config error: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(tls_cfg));
        let server_name = ServerName::try_from(host.clone())
            .map_err(|_| format!("Invalid TLS server name: {host}"))?;
        let tls = tokio::time::timeout(Duration::from_secs(6), connector.connect(server_name, tcp))
            .await
            .map_err(|_| "Deepgram TLS handshake timeout".to_string())?
            .map_err(|e| format!("Deepgram TLS error: {e}"))?;
        let (ws, _) = tokio_tungstenite::client_async(req, tls)
            .await
            .map_err(|e| format!("Deepgram WS handshake error: {e}"))?;
        run_ws_exchange(ws, pcm, fallback_lang, &mut on_partial).await
    } else {
        let (ws, _) = tokio_tungstenite::client_async(req, tcp)
            .await
            .map_err(|e| format!("Deepgram WS handshake error: {e}"))?;
        run_ws_exchange(ws, pcm, fallback_lang, &mut on_partial).await
    }
}

async fn run_ws_exchange<S, F>(
    ws: tokio_tungstenite::WebSocketStream<S>,
    pcm: &[f32],
    fallback_lang: &str,
    on_partial: &mut F,
) -> Result<AsrTranscription, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    F: FnMut(String, String),
{
    let (mut sink, mut stream) = ws.split();
    let pcm_bytes = pcm_f32_to_i16_le(pcm);
    // Stream in 100ms chunks (3200 bytes @ 16kHz linear16) for immediate interim results.
    for chunk in pcm_bytes.chunks(3_200) {
        sink.send(Message::Binary(chunk.to_vec().into()))
            .await
            .map_err(|e| format!("Deepgram WS send error: {e}"))?;
    }
    sink.send(Message::Text(r#"{"type":"Finalize"}"#.into()))
        .await
        .ok();
    sink.send(Message::Text(r#"{"type":"CloseStream"}"#.into()))
        .await
        .ok();

    let mut finals: Vec<String> = Vec::new();
    let mut last_partial = String::new();
    let mut detected_lang = fallback_lang.to_string();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        match tokio::time::timeout(remaining.min(Duration::from_secs(4)), stream.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Some((text, lang, is_final)) = parse_deepgram_ws_frame(&txt) {
                    if lang != "auto" && !lang.is_empty() {
                        detected_lang = lang.clone();
                    }
                    if is_final {
                        finals.push(text);
                    } else {
                        last_partial = text.clone();
                        on_partial(text, detected_lang.clone());
                    }
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => break,
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(e))) => {
                return Err(format!("Deepgram WS read error: {e}"));
            }
            Err(_) => break,
        }
    }
    let _ = sink.close().await;

    let merged = if !finals.is_empty() {
        finals.join(" ").trim().to_string()
    } else {
        last_partial
    };
    Ok(AsrTranscription {
        text: merged,
        language: detected_lang,
    })
}

/// Build Soniox real-time WebSocket endpoint URL (`wss://stt-rt.soniox.com/transcribe-websocket`).
pub fn soniox_ws_url(base_url: &str) -> String {
    let trimmed = base_url.trim_end_matches('/');
    let ws_base = if let Some(rest) = trimmed.strip_prefix("https://") {
        format!("wss://{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://") {
        format!("ws://{rest}")
    } else {
        trimmed.to_string()
    };
    if ws_base.ends_with("/transcribe-websocket") {
        ws_base
    } else {
        format!("{ws_base}/transcribe-websocket")
    }
}

/// Build the initial Soniox WebSocket config frame (no deprecated `api_key` in JSON;
/// auth is sent via `Authorization: Bearer <key>` HTTP header during handshake).
pub fn build_soniox_init_frame(model: &str, language: &str, vocabulary: &str) -> Value {
    let eff_model = if model.trim().is_empty() {
        "stt-rt-v6"
    } else {
        model.trim()
    };
    let mut cfg = serde_json::json!({
        "model": eff_model,
        "audio_format": "pcm_s16le",
        "sample_rate": 16000,
        "num_channels": 1,
        "enable_language_identification": true,
    });
    if !language.trim().is_empty() && !language.eq_ignore_ascii_case("auto") {
        cfg["language_hints"] = serde_json::json!([language.trim()]);
    }
    let terms: Vec<String> = vocabulary
        .split([',', ';', '\n'])
        .map(str::trim)
        .filter(|t| !t.is_empty() && t.chars().count() <= 60)
        .take(32)
        .map(String::from)
        .collect();
    if !terms.is_empty() {
        cfg["context"] = serde_json::json!({ "terms": terms });
    }
    cfg
}

/// Stream a 16 kHz mono PCM segment over WebSocket (ws:// or wss://) to Soniox Real-Time STT,
/// emitting interim partial subtitles via `on_partial` and returning the merged final text.
pub async fn stream_soniox_segment<F>(
    ws_url: &str,
    api_key: &str,
    pcm: &[f32],
    model: &str,
    fallback_lang: &str,
    vocabulary: &str,
    mut on_partial: F,
) -> Result<AsrTranscription, String>
where
    F: FnMut(String, String),
{
    let (use_tls, host, port) = parse_host_port(ws_url)?;
    let tcp = tokio::time::timeout(
        Duration::from_secs(6),
        TcpStream::connect((host.as_str(), port)),
    )
    .await
    .map_err(|_| "Soniox WS connect timeout".to_string())?
    .map_err(|e| format!("Soniox WS TCP error: {}", redact_and_truncate(&e.to_string(), 512)))?;

    let mut req = ws_url
        .into_client_request()
        .map_err(|e| format!("Invalid Soniox WS request: {e}"))?;
    if !api_key.is_empty() {
        let val = HeaderValue::from_str(&format!("Bearer {api_key}"))
            .map_err(|_| "Invalid Soniox API key header".to_string())?;
        req.headers_mut().insert("Authorization", val);
    }

    let init_frame = build_soniox_init_frame(model, fallback_lang, vocabulary);

    if use_tls {
        let roots = RootCertStore::from_iter(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let tls_cfg = ClientConfig::builder_with_provider(Arc::new(
            tokio_rustls::rustls::crypto::ring::default_provider(),
        ))
        .with_safe_default_protocol_versions()
        .map_err(|e| format!("TLS protocol config error: {e}"))?
        .with_root_certificates(roots)
        .with_no_client_auth();
        let connector = TlsConnector::from(Arc::new(tls_cfg));
        let server_name = ServerName::try_from(host.clone())
            .map_err(|_| format!("Invalid TLS server name: {host}"))?;
        let tls = tokio::time::timeout(Duration::from_secs(6), connector.connect(server_name, tcp))
            .await
            .map_err(|_| "Soniox TLS handshake timeout".to_string())?
            .map_err(|e| format!("Soniox TLS error: {e}"))?;
        let (ws, _) = tokio_tungstenite::client_async(req, tls)
            .await
            .map_err(|e| format!("Soniox WS handshake error: {e}"))?;
        run_soniox_exchange(ws, init_frame, pcm, fallback_lang, &mut on_partial).await
    } else {
        let (ws, _) = tokio_tungstenite::client_async(req, tcp)
            .await
            .map_err(|e| format!("Soniox WS handshake error: {e}"))?;
        run_soniox_exchange(ws, init_frame, pcm, fallback_lang, &mut on_partial).await
    }
}

async fn run_soniox_exchange<S, F>(
    ws: tokio_tungstenite::WebSocketStream<S>,
    init_frame: Value,
    pcm: &[f32],
    fallback_lang: &str,
    on_partial: &mut F,
) -> Result<AsrTranscription, String>
where
    S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin,
    F: FnMut(String, String),
{
    let (mut sink, mut stream) = ws.split();
    sink.send(Message::Text(init_frame.to_string().into()))
        .await
        .map_err(|e| format!("Soniox init frame error: {e}"))?;

    let pcm_bytes = pcm_f32_to_i16_le(pcm);
    for chunk in pcm_bytes.chunks(3200) {
        sink.send(Message::Binary(chunk.to_vec().into()))
            .await
            .map_err(|e| format!("Soniox WS send error: {e}"))?;
    }
    // Empty text frame signals end-of-audio in Soniox Real-Time WS protocol.
    let _ = sink.send(Message::Text("".into())).await;

    let mut finals = String::new();
    let mut last_partial = String::new();
    let mut detected_lang = fallback_lang.to_string();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(8);

    loop {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        if rem.is_zero() {
            break;
        }
        match tokio::time::timeout(rem, stream.next()).await {
            Ok(Some(Ok(Message::Text(txt)))) => {
                if let Ok(v) = serde_json::from_str::<Value>(&txt) {
                    if let Some(err_msg) = v["error_message"].as_str().filter(|s| !s.is_empty()) {
                        return Err(format!(
                            "Soniox WS error: {}",
                            redact_and_truncate(err_msg, 512)
                        ));
                    }
                    if let Some((text, lang, is_final)) = parse_soniox_ws_frame(&txt) {
                        if !lang.is_empty() && lang != "auto" {
                            detected_lang = lang;
                        }
                        if is_final {
                            if !finals.is_empty() && !text.starts_with(' ') {
                                finals.push(' ');
                            }
                            finals.push_str(&text);
                        } else {
                            last_partial = text.clone();
                            on_partial(text, detected_lang.clone());
                        }
                    }
                    if v["finished"].as_bool().unwrap_or(false) {
                        break;
                    }
                }
            }
            Ok(Some(Ok(Message::Close(_)))) | Ok(None) => break,
            Ok(Some(Ok(_))) => continue,
            Ok(Some(Err(e))) => {
                return Err(format!("Soniox WS read error: {e}"));
            }
            Err(_) => break,
        }
    }
    let _ = sink.close().await;

    let merged = if !finals.trim().is_empty() {
        finals.trim().to_string()
    } else {
        last_partial
    };
    Ok(AsrTranscription {
        text: merged,
        language: detected_lang,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{
        extract::ws::{Message as AxMsg, WebSocketUpgrade},
        routing::get,
        Router,
    };

    #[test]
    fn builds_deepgram_ws_url_with_keyterm_boosting() {
        let url = deepgram_ws_url(
            "https://api.deepgram.com/v1",
            "nova-3",
            "en",
            "SeaVoice, Qwen3 ASR",
        );
        assert!(url.starts_with("wss://api.deepgram.com/v1/listen?model=nova-3"));
        assert!(url.contains("encoding=linear16"));
        assert!(url.contains("language=en"));
        assert!(url.contains("keyterm=SeaVoice"));
        assert!(url.contains("keyterm=Qwen3%20ASR"));
    }

    #[test]
    fn parses_deepgram_and_soniox_streaming_frames() {
        let dg = r#"{"is_final":true,"channel":{"detected_language":"en","alternatives":[{"transcript":"hello world"}]}}"#;
        assert_eq!(
            parse_deepgram_ws_frame(dg),
            Some(("hello world".into(), "en".into(), true))
        );
        let sx = r#"{"tokens":[{"text":"سلام ","is_final":true,"language":"fa"},{"text":"دنیا","is_final":false,"language":"fa"}]}"#;
        assert_eq!(
            parse_soniox_ws_frame(sx),
            Some(("سلام دنیا".into(), "fa".into(), false))
        );
    }

    #[test]
    fn builds_soniox_url_and_init_frame_without_deprecated_api_key() {
        assert_eq!(
            soniox_ws_url("https://stt-rt.soniox.com"),
            "wss://stt-rt.soniox.com/transcribe-websocket"
        );
        assert_eq!(
            soniox_ws_url("http://127.0.0.1:9999/transcribe-websocket"),
            "ws://127.0.0.1:9999/transcribe-websocket"
        );
        let frame = build_soniox_init_frame("stt-rt-v6", "en", "SeaVoice, Rust");
        assert!(frame.get("api_key").is_none());
        assert_eq!(frame["model"], "stt-rt-v6");
        assert_eq!(frame["audio_format"], "pcm_s16le");
        assert_eq!(frame["language_hints"], serde_json::json!(["en"]));
        assert_eq!(frame["context"]["terms"], serde_json::json!(["SeaVoice", "Rust"]));
    }

    #[tokio::test]
    async fn streams_binary_pcm_and_collects_partials_and_final_over_ws() {
        let app = Router::new()
            .route(
                "/v1/listen",
                get(|ws: WebSocketUpgrade| async move {
                    ws.on_upgrade(|mut socket| async move {
                        let mut saw_binary = false;
                        while let Some(Ok(msg)) = socket.recv().await {
                            match msg {
                                AxMsg::Binary(b) if !b.is_empty() => saw_binary = true,
                                AxMsg::Text(t) if t.contains("Finalize") => {
                                    let _ = socket
                                        .send(AxMsg::Text(
                                            r#"{"is_final":false,"channel":{"detected_language":"en","alternatives":[{"transcript":"hello"}]}}"#.into(),
                                        ))
                                        .await;
                                    if saw_binary {
                                        let _ = socket
                                            .send(AxMsg::Text(
                                                r#"{"is_final":true,"channel":{"detected_language":"en","alternatives":[{"transcript":"hello streaming world"}]}}"#.into(),
                                            ))
                                            .await;
                                    }
                                    let _ = socket.close().await;
                                    break;
                                }
                                _ => {}
                            }
                        }
                    })
                }),
            )
            .route(
                "/transcribe-websocket",
                get(|ws: WebSocketUpgrade| async move {
                    ws.on_upgrade(|mut socket| async move {
                        let mut saw_init = false;
                        let mut saw_binary = false;
                        while let Some(Ok(msg)) = socket.recv().await {
                            match msg {
                                AxMsg::Text(t) if t.contains("pcm_s16le") && !t.contains("api_key") => {
                                    saw_init = true;
                                }
                                AxMsg::Binary(b) if !b.is_empty() => saw_binary = true,
                                AxMsg::Text(t) if t.is_empty() => {
                                    if saw_init && saw_binary {
                                        let _ = socket
                                            .send(AxMsg::Text(
                                                r#"{"tokens":[{"text":"hello","is_final":false,"language":"en"}]}"#.into(),
                                            ))
                                            .await;
                                        let _ = socket
                                            .send(AxMsg::Text(
                                                r#"{"tokens":[{"text":"hello soniox","is_final":true,"language":"en"}],"finished":true}"#.into(),
                                            ))
                                            .await;
                                    }
                                    break;
                                }
                                _ => {}
                            }
                        }
                    })
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let ws_url = deepgram_ws_url(&format!("http://{addr}/v1"), "nova-3", "en", "SeaVoice");
        let pcm = vec![0.1f32; 4_800];
        let mut partials = Vec::new();
        let res = stream_deepgram_segment(&ws_url, "dg_test_key", &pcm, "auto", |txt, _| {
            partials.push(txt);
        })
        .await
        .unwrap();
        assert_eq!(partials, vec!["hello".to_string()]);
        assert_eq!(res.text, "hello streaming world");
        assert_eq!(res.language, "en");

        let sx_url = soniox_ws_url(&format!("http://{addr}"));
        let mut sx_partials = Vec::new();
        let sx_res = stream_soniox_segment(
            &sx_url,
            "sx_test_key",
            &pcm,
            "stt-rt-v6",
            "auto",
            "SeaVoice",
            |txt, _| sx_partials.push(txt),
        )
        .await
        .unwrap();
        assert_eq!(sx_partials, vec!["hello".to_string()]);
        assert_eq!(sx_res.text, "hello soniox");
        assert_eq!(sx_res.language, "en");
        srv.abort();
    }
}
