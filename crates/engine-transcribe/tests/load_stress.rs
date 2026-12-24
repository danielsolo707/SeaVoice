//! High-pressure load/unload benchmark, concurrency stress & panic tests for `engine-transcribe`.
//! Run normal safety/panic tests:
//!   cargo test -p engine-transcribe --test load_stress
//! Run real-hardware GGUF benchmarks & heavy stress tests:
//!   cargo test -p engine-transcribe --test load_stress -- --ignored --nocapture

use engine_transcribe::catalog::{
    build_catalog_status_reports, check_single_catalog_model_status, resolve_model_path,
};
use engine_transcribe::TranscribeEngine;
use std::path::PathBuf;
use std::sync::{
    atomic::{AtomicU64, Ordering},
    Arc,
};
use std::thread;
use std::time::{Duration, Instant};

fn default_data_dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join("SeaVoice")
}

#[test]
fn panic_and_idle_stress_engine_stays_healthy() {
    let eng = Arc::new(TranscribeEngine::default());
    let temp = std::env::temp_dir().join(format!("seavoice_transcribe_panic_{}", std::process::id()));
    let _ = std::fs::create_dir_all(&temp);

    // 1. Missing / unknown / corrupt model errors cleanly without panicking.
    assert!(eng.load_model(&temp, "nonexistent_model_xyz").is_err());
    assert!(eng.status().last_error.is_some());
    assert!(!eng.status().loaded);

    // Import a corrupt fake GGUF file -> rejected cleanly without panicking.
    let bad_gguf = temp.join("corrupt.gguf");
    std::fs::write(&bad_gguf, b"NOT_A_VALID_GGUF_HEADER_123456").unwrap();
    assert!(engine_transcribe::import_custom_model_file(&temp, &bad_gguf).is_err());
    assert!(!eng.status().loaded);

    // 2. Silero VAD on hostile inputs (empty, NaN, Inf, giant amplitudes).
    assert!(!eng.contains_speech(&[]));
    assert!(!eng.contains_speech(&vec![0.0; 16_000]));
    assert!(eng.contains_speech(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1e9, -1e9]));

    // 3. 16 threads × 400 ops = 6,400 concurrent idle status/unload/cancel ops.
    let mut handles = Vec::new();
    for t in 0..16 {
        let e = eng.clone();
        handles.push(thread::spawn(move || {
            for i in 0..400 {
                match (t + i) % 4 {
                    0 => {
                        let st = e.status();
                        assert!(!st.loaded);
                    }
                    1 => {
                        let _ = e.unload();
                    }
                    2 => {
                        let _ = e.cancel_active();
                    }
                    _ => {
                        let _ = e.transcribe_pcm(&[0.2; 3200], Some("en"), "test", None);
                    }
                }
            }
        }));
    }
    for h in handles {
        h.join().expect("stress thread must not panic");
    }
    eng.flush_reaper();
    assert!(eng.reaper_idle());

    // 4. Single-model check matches catalog check cleanly.
    let single = check_single_catalog_model_status(&temp, "qwen3_asr06_b").unwrap();
    let all = build_catalog_status_reports(&temp);
    let from_all = all.iter().find(|m| m.id == "qwen3_asr06_b").unwrap();
    assert_eq!(single.status, from_all.status);
    assert_eq!(single.expected_bytes, from_all.expected_bytes);

    let _ = std::fs::remove_dir_all(&temp);
}

#[test]
#[ignore = "benchmarks and stress-tests real local GGUF models on disk"]
fn bench_after_optimization_and_extreme_stress() {
    let data_dir = default_data_dir();

    // 1. Measure catalog verification speedup (21 models vs single-model pre-check).
    let t_cat = Instant::now();
    let reports = build_catalog_status_reports(&data_dir);
    let cat_ms = t_cat.elapsed().as_secs_f64() * 1000.0;
    let t_single = Instant::now();
    let _ = check_single_catalog_model_status(&data_dir, "qwen3_asr06_b");
    let single_ms = t_single.elapsed().as_secs_f64() * 1000.0;
    println!(
        "[OPT] catalog_21={cat_ms:.2}ms single_check={single_ms:.3}ms ({} verified)",
        reports.iter().filter(|r| r.status == "verified").count()
    );

    // 2. Measure true hard load/unload vs async unload & coalesced reload on real GGUFs.
    let eng = Arc::new(TranscribeEngine::default());
    for mid in ["qwen3_asr06_b", "parakeet_unified_en"] {
        if resolve_model_path(&data_dir, mid).is_none() {
            println!("[OPT] {mid} not on disk, skipping");
            continue;
        }
        println!("[OPT] === {mid} ===");
        // Cold / hard load + hard sync unload (honest full mmap load/free timing!)
        for cycle in 0..3 {
            let t0 = Instant::now();
            let st = eng.load_model(&data_dir, mid).unwrap();
            let load_ms = t0.elapsed().as_secs_f64() * 1000.0;
            let t1 = Instant::now();
            let _ = eng.unload_sync();
            let unload_sync_ms = t1.elapsed().as_secs_f64() * 1000.0;
            println!(
                "  hard cycle {cycle} [{}]: load={load_ms:.2}ms unload_sync={unload_sync_ms:.2}ms total={:.2}ms",
                st.backend,
                load_ms + unload_sync_ms
            );
        }

        // Async unload + instant reload bounce (common user toggle / stress pattern!)
        let _ = eng.load_model(&data_dir, mid).unwrap();
        let mut bounce_loads = Vec::new();
        let mut bounce_unloads = Vec::new();
        for _ in 0..20 {
            let tu = Instant::now();
            let prev = eng.unload();
            bounce_unloads.push(tu.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(prev.as_deref(), Some(mid));
            assert!(!eng.status().loaded);

            let tl = Instant::now();
            let st = eng.load_model(&data_dir, mid).unwrap();
            bounce_loads.push(tl.elapsed().as_secs_f64() * 1000.0);
            assert!(st.loaded);
        }
        let avg_load: f64 = bounce_loads.iter().sum::<f64>() / bounce_loads.len() as f64;
        let avg_unload: f64 = bounce_unloads.iter().sum::<f64>() / bounce_unloads.len() as f64;
        println!(
            "  20x async bounce: avg_load={avg_load:.4}ms avg_unload={avg_unload:.4}ms total={:.4}ms reclaim_hits={}",
            avg_load + avg_unload,
            eng.status().reclaim_hits
        );

        // Verify reaper ACTUALLY frees memory after RECLAIM_GRACE!
        let _ = eng.unload();
        assert!(!eng.status().loaded);
        thread::sleep(Duration::from_millis(550));
        assert!(eng.reaper_idle(), "reaper must release model after grace period!");
        println!("  post-grace reaper idle: true (memory genuinely freed)");
    }

    // 3. Model switching stress (strict single-active-model discipline!)
    if resolve_model_path(&data_dir, "qwen3_asr06_b").is_some()
        && resolve_model_path(&data_dir, "parakeet_unified_en").is_some()
    {
        let t_sw = Instant::now();
        for i in 0..8 {
            let target = if i % 2 == 0 { "qwen3_asr06_b" } else { "parakeet_unified_en" };
            let st = eng.load_model(&data_dir, target).unwrap();
            assert_eq!(st.model_id.as_deref(), Some(target));
        }
        println!(
            "[STRESS] 8 full model swaps (qwen3 <-> parakeet) in {:.2}ms (avg {:.2}ms/swap)",
            t_sw.elapsed().as_secs_f64() * 1000.0,
            t_sw.elapsed().as_secs_f64() * 1000.0 / 8.0
        );
    }

    // 4. Heavy concurrency stress: 12 concurrent callers racing load/unload/status!
    let max_status_us = Arc::new(AtomicU64::new(0));
    let mut threads = Vec::new();
    for tid in 0..12 {
        let e = eng.clone();
        let d = data_dir.clone();
        let msu = max_status_us.clone();
        threads.push(thread::spawn(move || {
            for i in 0..25 {
                let ts = Instant::now();
                let _ = e.status();
                let us = ts.elapsed().as_micros() as u64;
                msu.fetch_max(us, Ordering::Relaxed);
                match (tid + i) % 3 {
                    0 => {
                        let _ = e.load_model(&d, "qwen3_asr06_b");
                    }
                    1 => {
                        let _ = e.unload();
                    }
                    _ => {
                        let _ = e.cancel_active();
                    }
                }
            }
        }));
    }
    for t in threads {
        t.join().expect("concurrent load/unload thread panicked");
    }
    let _ = eng.unload_all();
    assert!(eng.reaper_idle());
    assert!(!eng.status().loaded);
    println!(
        "[STRESS] 12 threads × 25 mixed load/unload/cancel ops completed cleanly; max lock-free status()={:.3}ms",
        max_status_us.load(Ordering::Relaxed) as f64 / 1000.0
    );
}
