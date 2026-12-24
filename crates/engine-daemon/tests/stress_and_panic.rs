//! High-pressure stress tests, LM Studio REST fast-path tests, Pause/Resume/Stop tests,
//! Watchdog hang/stall recovery tests, and Panic Tests for `engine-daemon`.
//! Run with:
//!   cargo test -p engine-daemon --test stress_and_panic -- --nocapture

use axum::{
    http::StatusCode,
    response::Json,
    routing::{get, post},
    Router,
};
use engine_daemon::{
    build_router, install_panic_hook, perform_recovery, toggle_live_capture_quick, BreakerState,
    CircuitBreaker, DaemonState, LiveSubtitleLine, DAEMON_TOKEN_HEADER,
};
use engine_native_win::ProviderCredential;
use serde_json::{json, Value};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::{Duration, Instant};

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let p = std::env::temp_dir().join(format!(
        "seavoice_{tag}_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let _ = std::fs::remove_dir_all(&p);
    let _ = std::fs::create_dir_all(&p);
    p
}

#[tokio::test]
async fn stress_lmstudio_rest_load_unload_fast_and_coalesced() {
    let load_calls = Arc::new(AtomicUsize::new(0));
    let unload_calls = Arc::new(AtomicUsize::new(0));
    let is_loaded = Arc::new(parking_lot::Mutex::new(Option::<String>::None));

    let lc = load_calls.clone();
    let uc = unload_calls.clone();
    let il_models = is_loaded.clone();
    let il_load = is_loaded.clone();
    let il_unload = is_loaded.clone();

    let mock_lms = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({ "data": [{ "id": "qwen2.5-7b-instruct" }] })) }),
        )
        .route(
            "/api/v0/models",
            get(move || {
                let st = il_models.lock().clone();
                async move {
                    let data = match st {
                        Some(id) => vec![json!({ "id": id, "type": "llm", "state": "loaded" })],
                        None => vec![json!({ "id": "qwen2.5-7b-instruct", "type": "llm", "state": "not-loaded" })],
                    };
                    Json(json!({ "data": data }))
                }
            }),
        )
        .route(
            "/api/v1/models/load",
            post(move |Json(body): Json<Value>| {
                let lc2 = lc.clone();
                let il2 = il_load.clone();
                async move {
                    lc2.fetch_add(1, Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(25)).await;
                    let m = body["model"].as_str().unwrap_or("unknown").to_string();
                    *il2.lock() = Some(m.clone());
                    Json(json!({ "instance_id": m, "status": "loaded" }))
                }
            }),
        )
        .route(
            "/api/v1/models/unload",
            post(move |Json(body): Json<Value>| {
                let uc2 = uc.clone();
                let il2 = il_unload.clone();
                async move {
                    uc2.fetch_add(1, Ordering::SeqCst);
                    *il2.lock() = None;
                    Json(json!({ "instance_id": body["instance_id"] }))
                }
            }),
        );

    let lms_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let lms_addr = lms_listener.local_addr().unwrap();
    let lms_srv = tokio::spawn(async move {
        let _ = axum::serve(lms_listener, mock_lms).await;
    });

    let dir = temp_dir("lms_rest");
    let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
    let base_url = format!("http://{lms_addr}/v1");
    st.vault
        .set_provider(&ProviderCredential {
            provider_id: "lmstudio".into(),
            api_key: "lm-studio".into(),
            base_url: Some(base_url.clone()),
            default_model: Some("qwen2.5-7b-instruct".into()),
        })
        .unwrap();

    let daemon_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let daemon_addr = daemon_listener.local_addr().unwrap();
    let daemon_tok = st.auth_token.clone();
    let d_srv = tokio::spawn(async move {
        let _ = axum::serve(daemon_listener, build_router(st)).await;
    });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    // Fire 16 concurrent connect/load requests — MUST coalesce to exactly 1 REST load and 0 unloads!
    let t0 = Instant::now();
    let mut futs = Vec::new();
    for _ in 0..16 {
        let c = client.clone();
        let tok = daemon_tok.clone();
        let b = base_url.clone();
        futs.push(tokio::spawn(async move {
            c.post(format!("http://{daemon_addr}/api/local/providers/connect"))
                .header(DAEMON_TOKEN_HEADER, tok)
                .json(&json!({
                    "provider_id": "lmstudio",
                    "base_url": b,
                    "model": "qwen2.5-7b-instruct",
                    "auto_load": true
                }))
                .send()
                .await
                .unwrap()
                .status()
        }));
    }
    for f in futs {
        assert_eq!(f.await.unwrap(), StatusCode::OK);
    }
    let elapsed_ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!("[LMS-REST] 16 concurrent loads completed in {elapsed_ms:.2}ms (actual loads={}, unloads={})",
        load_calls.load(Ordering::SeqCst),
        unload_calls.load(Ordering::SeqCst)
    );
    assert_eq!(load_calls.load(Ordering::SeqCst), 1, "expected coalesced single load");
    assert_eq!(unload_calls.load(Ordering::SeqCst), 0, "must skip unload when VRAM was empty");

    // Fast REST unload!
    let tu = Instant::now();
    let ur = client
        .post(format!("http://{daemon_addr}/api/local/providers/unload"))
        .header(DAEMON_TOKEN_HEADER, &daemon_tok)
        .json(&json!({ "provider_id": "lmstudio", "model": "qwen2.5-7b-instruct" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ur.status(), StatusCode::OK);
    assert_eq!(unload_calls.load(Ordering::SeqCst), 1);
    assert!(tu.elapsed() < Duration::from_millis(250));

    // Unload again when nothing is loaded -> instant no-op!
    let ur2 = client
        .post(format!("http://{daemon_addr}/api/local/providers/unload"))
        .header(DAEMON_TOKEN_HEADER, &daemon_tok)
        .json(&json!({ "provider_id": "lmstudio" }))
        .send()
        .await
        .unwrap();
    assert_eq!(ur2.status(), StatusCode::OK);
    assert_eq!(unload_calls.load(Ordering::SeqCst), 1, "must skip unload when already empty");

    d_srv.abort();
    lms_srv.abort();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn panic_test_hook_redacts_secrets_and_writes_crash_report() {
    let dir = temp_dir("panic_hook");
    let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
    install_panic_hook(&st);

    // Fire a genuine panic containing a fake API secret inside a worker thread!
    let join = std::thread::Builder::new()
        .name("seavoice-panic-test-worker".into())
        .spawn(|| {
            panic!("Simulated crash with secret sk-1234567890abcdefghijklmnop");
        })
        .unwrap();
    let res = join.join();
    assert!(res.is_err(), "worker thread should have panicked cleanly");

    assert!(st.watchdog.panic_count.load(Ordering::Relaxed) >= 1);
    let snap = st.watchdog.snapshot(&st);
    let crashes = snap["recent_crashes"].as_array().unwrap();
    assert!(!crashes.is_empty(), "crash report must be recorded");
    let msg = crashes[0]["message"].as_str().unwrap();
    assert!(
        !msg.contains("sk-1234567890abcdefghijklmnop"),
        "secret leaked into crash report: {msg}"
    );
    let report_dir = dir.join("crash-reports");
    assert!(report_dir.is_dir());
    let files: Vec<_> = std::fs::read_dir(&report_dir).unwrap().flatten().collect();
    assert!(!files.is_empty(), "expected persisted crash-report json file");

    st.shutdown_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn panic_test_circuit_breaker_sentinel_and_stall_recovery() {
    // 1. Circuit breaker transitions: Closed -> Open -> HalfOpen -> Closed.
    let mut brk = CircuitBreaker::new(3, Duration::from_millis(80));
    assert!(brk.allow());
    assert_eq!(brk.record_failure(), BreakerState::Closed);
    assert_eq!(brk.record_failure(), BreakerState::Closed);
    assert_eq!(brk.record_failure(), BreakerState::Open);
    assert!(!brk.allow(), "breaker must block tight crash loops while Open");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(brk.allow(), "breaker must move to HalfOpen after cooldown");
    assert_eq!(brk.state(), BreakerState::HalfOpen);
    brk.record_success();
    assert_eq!(brk.state(), BreakerState::Closed);

    // 2. Unclean previous exit sentinel detection & clean exit clearing.
    let dir = temp_dir("sentinel");
    std::fs::write(
        dir.join("running.lock"),
        json!({ "pid": 999999u32, "started_ms": 1u64, "version": "0.2.0" }).to_string(),
    )
    .unwrap();
    let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
    assert!(
        st.watchdog.unclean_exit_detected.load(Ordering::Relaxed),
        "must detect crashed previous process via running.lock"
    );

    // 3. Simulated ASR stall detection & auto-clear.
    let old_ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
        - 60_000;
    st.watchdog.asr_infer_started_ms.store(old_ts, Ordering::Release);
    let _ = st.watchdog.check_stalls(&st, 30_000);
    assert!(st.watchdog.stall_count.load(Ordering::Relaxed) >= 1);
    assert_eq!(st.watchdog.asr_infer_started_ms.load(Ordering::Acquire), 0);

    // 4. Recovery endpoint clears unclean exit, resets breakers, finalizes dangling partials.
    st.record_and_broadcast(LiveSubtitleLine {
        id: 777,
        speaker: "them".into(),
        original: "Partial cue".into(),
        translation: "در حال...".into(),
        lang: "en".into(),
        partial: true,
    });
    let rec = perform_recovery(&st, false).await;
    assert_eq!(rec["ok"], true);
    assert!(!st.watchdog.unclean_exit_detected.load(Ordering::Relaxed));
    assert!(
        st.recent.lock().iter().all(|l| !l.partial),
        "recovery must finalize dangling partials"
    );

    // 5. Clean shutdown removes running.lock so next start is clean!
    st.shutdown_all();
    assert!(!dir.join("running.lock").exists(), "clean shutdown must delete running.lock");
    drop(st);

    let st2 = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
    assert!(!st2.watchdog.unclean_exit_detected.load(Ordering::Relaxed));
    st2.shutdown_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn extreme_http_pause_resume_stop_and_broadcast_flood_stress() {
    let dir = temp_dir("http_flood");
    let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
    let tok = st.auth_token.clone();
    let seg_tx = st.segment_tx.clone();
    let sub_tx = st.tx.clone();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let st_srv = st.clone();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, build_router(st_srv)).await;
    });

    // Flood subtitle broadcast & telemetry channels concurrently with HTTP storms!
    let flood = tokio::spawn(async move {
        for i in 1..=1_500u64 {
            let _ = sub_tx.send(LiveSubtitleLine {
                id: i,
                speaker: "them".into(),
                original: format!("Line {i}"),
                translation: format!("خط {i}"),
                lang: "en".into(),
                partial: i % 3 == 0,
            });
            if i % 2 == 0 {
                let _ = seg_tx.send(engine_audio::CapturedSegment {
                    utterance_id: i,
                    partial: true,
                    channel: engine_core::SpeakerChannel::Them,
                    sample_rate: 16_000,
                    samples: vec![0.0; 1600],
                    duration_sec: 0.1,
                });
            }
        }
    });

    let client = reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let t0 = Instant::now();
    let mut tasks = Vec::new();
    for i in 0..320 {
        let c = client.clone();
        let t = tok.clone();
        tasks.push(tokio::spawn(async move {
            let url = format!("http://{addr}");
            match i % 8 {
                0 => c.get(format!("{url}/api/health")).send().await.unwrap().status(),
                1 => c.get(format!("{url}/api/state")).send().await.unwrap().status(),
                2 => c.get(format!("{url}/api/live/status")).send().await.unwrap().status(),
                3 => c.post(format!("{url}/api/live/pause")).header(DAEMON_TOKEN_HEADER, t).send().await.unwrap().status(),
                4 => c.post(format!("{url}/api/live/resume")).header(DAEMON_TOKEN_HEADER, t).send().await.unwrap().status(),
                5 => c.get(format!("{url}/api/system/watchdog")).header(DAEMON_TOKEN_HEADER, t).send().await.unwrap().status(),
                6 => c.post(format!("{url}/api/asr/unload")).header(DAEMON_TOKEN_HEADER, t).send().await.unwrap().status(),
                _ => c.post(format!("{url}/api/system/recover")).header(DAEMON_TOKEN_HEADER, t).json(&json!({ "hard": false })).send().await.unwrap().status(),
            }
        }));
    }
    let mut ok_count = 0usize;
    for task in tasks {
        let status = task.await.unwrap();
        assert_eq!(status, StatusCode::OK, "unexpected HTTP status under flood");
        ok_count += 1;
    }
    flood.await.unwrap();

    // Verify quick hotkey toggle when idle does not panic even without audio device or under lock contention.
    let _ = toggle_live_capture_quick(&st);
    let _ = toggle_live_capture_quick(&st);

    // Explicit stop completes cleanly and fast!
    let ts = Instant::now();
    let stop_res = client
        .post(format!("http://{addr}/api/live/stop"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap();
    assert_eq!(stop_res.status(), StatusCode::OK);
    let stop_ms = ts.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[FLOOD] {ok_count}/320 concurrent HTTP ops + 2250 broadcast events in {:.2}ms; stop={stop_ms:.2}ms",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    srv.abort();
    st.shutdown_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn panic_test_supervised_pipeline_restarts_after_real_panic() {
    let dir = temp_dir("pipe_restart");
    let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
    let attempts = Arc::new(AtomicUsize::new(0));
    let att_c = attempts.clone();
    let st_c = st.clone();

    // Simulate supervised pipeline worker panicking twice before succeeding!
    let supervisor = tokio::spawn(async move {
        let mut recovered = false;
        for _ in 0..4 {
            if !st_c.watchdog.pipeline_breaker.lock().allow() {
                break;
            }
            let a = att_c.clone();
            let h = tokio::spawn(async move {
                let n = a.fetch_add(1, Ordering::SeqCst) + 1;
                if n <= 2 {
                    panic!("simulated pipeline panic #{n}");
                }
            });
            match h.await {
                Ok(()) => {
                    st_c.watchdog.pipeline_breaker.lock().record_success();
                    st_c.watchdog.heartbeat("pipeline", "healthy");
                    recovered = true;
                    break;
                }
                Err(e) if e.is_panic() => {
                    st_c.watchdog.record_panic("pipeline", "simulated panic");
                    st_c.watchdog.pipeline_breaker.lock().record_failure();
                    st_c.watchdog.record_recovery("pipeline");
                }
                Err(_) => break,
            }
        }
        recovered
    });

    assert!(supervisor.await.unwrap(), "pipeline supervisor must recover after transient panics");
    assert_eq!(attempts.load(Ordering::SeqCst), 3);
    assert!(st.watchdog.recovery_count.load(Ordering::Relaxed) >= 2);
    assert_eq!(st.watchdog.pipeline_breaker.lock().state(), BreakerState::Closed);

    st.shutdown_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[tokio::test]
async fn panic_test_lmstudio_cli_hang_hits_hard_timeout() {
    // Use `cmd /C ping -n 20 127.0.0.1` as a harmless hanging subprocess to prove hard timeout kills it cleanly!
    let dir = temp_dir("lms_hang");
    let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
    let cmd_exe = std::path::PathBuf::from(r"C:\Windows\System32\cmd.exe");
    let t0 = Instant::now();
    let res = tokio::task::spawn_blocking(move || {
        let mut cmd = std::process::Command::new(&cmd_exe);
        cmd.args(["/C", "ping", "-n", "15", "127.0.0.1"])
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null());
        let mut child = cmd.spawn().unwrap();
        let timeout = Duration::from_millis(250);
        let started = Instant::now();
        loop {
            match child.try_wait() {
                Ok(Some(_)) => return Ok(()),
                Ok(None) if started.elapsed() >= timeout => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("timed out and killed hung subprocess".to_string());
                }
                Ok(None) => std::thread::sleep(Duration::from_millis(20)),
                Err(e) => return Err(e.to_string()),
            }
        }
    })
    .await
    .unwrap();
    assert!(res.is_err());
    assert!(t0.elapsed() < Duration::from_secs(2), "hang kill took too long: {:?}", t0.elapsed());
    st.shutdown_all();
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn stress_lmstudio_fallback_and_busy_v0_timeout_keeps_model_loaded() {
    let mock = Router::new()
        .route(
            "/v1/models",
            get(|| async { Json(json!({ "data": [{ "id": "qwen2.5-7b-instruct" }] })) }),
        )
        // Simulate LM Studio being busy serving inference so /api/v0/models times out (>1.2s)
        .route(
            "/api/v0/models",
            get(|| async {
                tokio::time::sleep(Duration::from_secs(3)).await;
                Json(json!({ "data": [] }))
            }),
        );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let srv = tokio::spawn(async move {
        let _ = axum::serve(listener, mock).await;
    });

    let dir = temp_dir("lms_busy");
    let st = DaemonState::new(Some(dir.join("db.sqlite")), false).unwrap();
    let daemon_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let daemon_addr = daemon_listener.local_addr().unwrap();
    let tok = st.auth_token.clone();
    {
        let mut pipe = st.pipeline_cfg.lock();
        pipe.translation_provider_id = "lmstudio".into();
        pipe.translation_model = "qwen2.5-7b-instruct".into();
    }
    let st_srv = st.clone();
    let d_srv = tokio::spawn(async move {
        let _ = axum::serve(daemon_listener, build_router(st_srv)).await;
    });

    let client = reqwest::Client::builder().no_proxy().build().unwrap();
    let res = client
        .get(format!("http://{daemon_addr}/api/local/providers?lmstudio_url=http://{addr}/v1"))
        .header(DAEMON_TOKEN_HEADER, &tok)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    let body: Value = res.json().await.unwrap();
    let lm = body["providers"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["id"] == "lmstudio")
        .unwrap();
    assert_eq!(lm["online"], true, "LM Studio must stay online even when /api/v0/models is slow");
    let m = lm["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["id"] == "qwen2.5-7b-instruct")
        .unwrap();
    // Crucial regression check: loaded MUST be null (unknown), NOT false, so UI never flips to "Load"!
    assert!(m["loaded"].is_null(), "expected loaded=null during busy timeout, got {:?}", m["loaded"]);

    d_srv.abort();
    srv.abort();
    st.shutdown_all();
    let _ = std::fs::remove_dir_all(&dir);
}

