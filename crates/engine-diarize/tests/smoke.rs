use engine_diarize::{resolve_diarizer_assets, SpeakerEmbedder, SAMPLE_RATE};
use std::f32::consts::PI;

#[test]
fn real_bundled_wespeaker_cpu_and_auto_directml() {
    let Some(assets) = resolve_diarizer_assets() else {
        eprintln!("Skipping real ONNX smoke test: bundled runtime/diarize/ not found");
        return;
    };
    eprintln!("Testing real bundled assets: {:?} / {:?}", assets.ort_dll, assets.model_onnx);

    // 2.2 seconds of multi-harmonic synthetic speech-like signal
    let n = (SAMPLE_RATE as f32 * 2.2) as usize;
    let pcm_a: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / SAMPLE_RATE as f32;
            0.2 * (2.0 * PI * 140.0 * t).sin()
                + 0.1 * (2.0 * PI * 420.0 * t).sin()
                + 0.08 * (2.0 * PI * 1100.0 * t).sin()
        })
        .collect();
    let pcm_b: Vec<f32> = (0..n)
        .map(|i| {
            let t = i as f32 / SAMPLE_RATE as f32;
            0.2 * (2.0 * PI * 260.0 * t).sin()
                + 0.12 * (2.0 * PI * 880.0 * t).sin()
                + 0.07 * (2.0 * PI * 2400.0 * t).sin()
        })
        .collect();

    // Test Auto (tries DirectML GPU if available, falls back cleanly to CPU)
    let embedder = SpeakerEmbedder::new();
    embedder
        .ensure_loaded("auto", true, 4096, false)
        .expect("ensure_loaded(auto) failed");
    let st = embedder.status();
    eprintln!(
        "Loaded backend={} fallback_reason={:?} last_error={:?}",
        st.backend, st.fallback_reason, st.last_error
    );

    let (ea, mixed_a, ms_a) = embedder
        .embed_with_overlap_check(&pcm_a)
        .expect("embed pcm_a failed");
    let (eb, _mixed_b, ms_b) = embedder
        .embed_with_overlap_check(&pcm_b)
        .expect("embed pcm_b failed");
    eprintln!(
        "Embedding dim={} mixed_a={} ms_a={}ms ms_b={}ms sim(a,b)={:.4}",
        ea.len(),
        mixed_a,
        ms_a,
        ms_b,
        engine_diarize::cosine_similarity(&ea, &eb)
    );
    assert_eq!(ea.len(), 256, "WeSpeaker ResNet34-LM must emit 256-d embeddings");
    assert_eq!(eb.len(), 256);
    assert!(ea.iter().all(|v| v.is_finite()));
    let norm: f32 = ea.iter().map(|x| x * x).sum::<f32>().sqrt();
    assert!((norm - 1.0).abs() < 1e-3, "embedding must be L2-normalized, got {norm}");
}
