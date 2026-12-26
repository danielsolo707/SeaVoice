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

    // Silence-padding invariance test: adding 1.0s leading + 1.0s trailing silence must
    // preserve high same-speaker cosine similarity instead of collapsing CMN.
    let mut pcm_a_padded = vec![0.0f32; SAMPLE_RATE];
    pcm_a_padded.extend_from_slice(&pcm_a);
    pcm_a_padded.extend_from_slice(&vec![0.0f32; SAMPLE_RATE]);
    let res_pad = embedder
        .embed_trimmed(&pcm_a_padded)
        .expect("embed padded failed");
    let sim_same_padded = engine_diarize::cosine_similarity(&ea, &res_pad.embedding);
    eprintln!(
        "Silence-padded same-speaker sim={:.4}, voiced_sec={:.2}s",
        sim_same_padded, res_pad.voiced_sec
    );
    assert!(
        sim_same_padded > 0.80,
        "Silence padding broke same-speaker similarity: {sim_same_padded:.4}"
    );
    assert!(
        (res_pad.voiced_sec - 2.2).abs() < 0.35,
        "Expected ~2.2s voiced duration after silence trim, got {:.2}s",
        res_pad.voiced_sec
    );

    // Multi-turn 2-speaker stability test: alternating voice A and voice B (with slight volume/silence variation)
    // must stabilize at <= 2 speakers, never exploding into phantom speakers!
    let mut cl = engine_diarize::SessionClusterer::new(
        Some(1),
        engine_diarize::ClusterSensitivity::Balanced,
    );
    let mut pcm_a_quiet: Vec<f32> = pcm_a.iter().map(|&s| s * 0.45).collect();
    pcm_a_quiet.extend_from_slice(&vec![0.0f32; SAMPLE_RATE / 2]);
    let mut pcm_b_quiet: Vec<f32> = pcm_b.iter().map(|&s| s * 0.50).collect();
    pcm_b_quiet.extend_from_slice(&vec![0.0f32; SAMPLE_RATE / 2]);

    let turns = [
        (&pcm_a[..], 10.0),
        (&pcm_b[..], 14.0),
        (&pcm_a_padded[..], 18.0),
        (&pcm_b_quiet[..], 23.0),
        (&pcm_a_quiet[..], 28.0),
    ];
    let mut ids = Vec::new();
    for (pcm, ts) in turns {
        let r = embedder.embed_trimmed(pcm).expect("embed turn failed");
        let dec = cl.assign(Some(&r.embedding), r.voiced_sec, ts, r.mixed);
        ids.push(dec.speaker_id);
    }
    eprintln!(
        "2-speaker turns ids={ids:?} total_speakers={}",
        cl.speaker_count()
    );
    assert!(
        cl.speaker_count() <= 2,
        "Expected <=2 speakers for 2 alternating voices, got {} (ids={ids:?})",
        cl.speaker_count()
    );
    assert_eq!(ids[0], ids[2], "Padded A must match A");
    assert_eq!(ids[0], ids[4], "Quiet A must match A");

    // Optional real-voice benchmark when `SEAVOICE_TEST_VOICES_DIR` contains david_0..3.wav and zira_0..3.wav
    if let Ok(dir) = std::env::var("SEAVOICE_TEST_VOICES_DIR") {
        let load_wav = |name: &str| -> Vec<f32> {
            let bytes = std::fs::read(std::path::Path::new(&dir).join(name)).expect("read wav");
            // Standard 44-byte PCM16 WAV header
            bytes[44..]
                .chunks_exact(2)
                .map(|c| i16::from_le_bytes([c[0], c[1]]) as f32 / 32768.0)
                .collect()
        };
        let d_embs: Vec<_> = (0..4)
            .map(|i| embedder.embed_trimmed(&load_wav(&format!("david_{i}.wav"))).unwrap())
            .collect();
        let z_embs: Vec<_> = (0..4)
            .map(|i| embedder.embed_trimmed(&load_wav(&format!("zira_{i}.wav"))).unwrap())
            .collect();

        let same_d: Vec<f32> = (1..4)
            .map(|i| engine_diarize::cosine_similarity(&d_embs[0].embedding, &d_embs[i].embedding))
            .collect();
        let same_z: Vec<f32> = (1..4)
            .map(|i| engine_diarize::cosine_similarity(&z_embs[0].embedding, &z_embs[i].embedding))
            .collect();
        let cross: Vec<f32> = (0..4)
            .map(|i| engine_diarize::cosine_similarity(&d_embs[i].embedding, &z_embs[i].embedding))
            .collect();
        eprintln!("REAL VOICE sims: same_david={same_d:.3?} same_zira={same_z:.3?} cross_d_vs_z={cross:.3?}");

        let mut real_cl = engine_diarize::SessionClusterer::new(
            Some(777),
            engine_diarize::ClusterSensitivity::Balanced,
        );
        let mut real_ids = Vec::new();
        for i in 0..4 {
            let dd = real_cl.assign(Some(&d_embs[i].embedding), d_embs[i].voiced_sec, 10.0 + i as f64 * 10.0, d_embs[i].mixed);
            let dz = real_cl.assign(Some(&z_embs[i].embedding), z_embs[i].voiced_sec, 15.0 + i as f64 * 10.0, z_embs[i].mixed);
            real_ids.push((dd.speaker_id, dz.speaker_id));
        }
        eprintln!("REAL VOICE interleaved cluster IDs={real_ids:?} total_speakers={}", real_cl.speaker_count());
        assert_eq!(real_cl.speaker_count(), 2, "2 real voices must cluster into exactly 2 speakers!");
        for (did, zid) in &real_ids {
            assert_eq!(*did, Some(1), "All David utterances must stay Speaker 1");
            assert_eq!(*zid, Some(2), "All Zira utterances must stay Speaker 2");
        }
    }
}
