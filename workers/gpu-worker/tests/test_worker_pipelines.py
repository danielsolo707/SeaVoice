"""Unit & integration tests for SeaVoice Dubbing, Visual Lip-Sync, and Compute Worker HTTP server."""

from __future__ import annotations

import json
from pathlib import Path
from urllib.request import Request, urlopen

from seavoice_worker.dubbing_pipeline import (
    DubCueSpec,
    assess_cue_timing,
    build_incremental_dub_plan,
    build_multitrack_ffmpeg_cmd,
    select_per_line_reference_window,
)
from seavoice_worker.lipsync_pipeline import (
    LipSyncJobSpec,
    ShotSegment,
    build_lipsync_plan,
    resolve_lipsync_route,
)
from seavoice_worker.server import ComputeWorkerServer


def test_dubbing_timing_warning_reference_window_and_incremental_reuse(tmp_path: Path):
    c1 = DubCueSpec(
        index=1,
        start_sec=1.0,
        end_sec=4.0,
        speaker_id="spk_0",
        original_text="سلام دنیا",
        translated_text="Hello world",
        take_audio_path=str(tmp_path / "take1.wav"),
    )
    c2 = DubCueSpec(
        index=2,
        start_sec=4.5,
        end_sec=6.0,
        speaker_id="spk_1",
        original_text="جمله خیلی طولانی",
        translated_text="An extremely long translated sentence that will exceed 1.5x speed",
    )

    ok_timing = assess_cue_timing(c1, raw_audio_sec=3.6)
    assert ok_timing.exceeds_natural_cap is False

    bad_timing = assess_cue_timing(c2, raw_audio_sec=3.2)
    assert bad_timing.exceeds_natural_cap is True
    assert "Shorten" in bad_timing.recommendation

    ref_s, ref_e = select_per_line_reference_window(c2, video_duration_sec=120.0)
    assert round(ref_e - ref_s, 2) >= 3.0

    plan = build_incremental_dub_plan(
        tmp_path,
        [c1, c2],
        cached_fingerprints={1: c1.content_fingerprint()},
        keep_music_and_ambience=True,
    )
    assert plan.cues_reused == [1]
    assert plan.cues_to_generate == [2]
    assert plan.clean_vocal_wav_path.endswith("dubbed_vocals_clean.wav")

    cmd = build_multitrack_ffmpeg_cmd("in.mp4", "mix.wav", "out.mp4", target_lang_iso639_2="eng")
    assert "language=eng" in cmd
    assert "0:a:0?" in cmd


def test_lipsync_vram_routing_shot_filtering_and_remux():
    # RTX 4070 8GB runs MuseTalk 1.5 locally, but routes LatentSync 1.6 (18GB) to Tier 3 Cloud GPU
    assert resolve_lipsync_route("musetalk-1.5-realtime", 8.0)["route"] == "local"
    assert resolve_lipsync_route("latentsync-1.6-512", 8.0)["route"] == "cloud-gpu"
    assert resolve_lipsync_route("latentsync-1.6-512", 24.0)["route"] == "local"

    shots = [
        ShotSegment(1, 0.0, 4.0, "spk_0", frontal_face_score=0.92),
        ShotSegment(2, 4.0, 7.0, "spk_0", frontal_face_score=0.20),  # profile
        ShotSegment(3, 7.0, 10.0, "spk_1", frontal_face_score=0.88, mouth_occluded=True),
        ShotSegment(4, 10.0, 14.0, "spk_1", frontal_face_score=0.90, is_broll=True),
    ]
    plan = build_lipsync_plan(
        LipSyncJobSpec(
            source_video="clip.mp4",
            clean_vocal_wav="vocals.wav",
            ambience_wav="bgm.wav",
            output_video="final.mp4",
            engine="musetalk-1.5-realtime",
            target_fps=25,
            bbox_shift=-4,
            local_vram_gb=8.0,
        ),
        shots,
    )
    assert len(plan["shots_to_lipsync"]) == 1
    assert len(plan["shots_passthrough"]) == 3
    assert "fps=25" in plan["normalize_cmd"]
    assert "-filter_complex" in plan["remux_cmd"]


def test_compute_worker_http_health_auth_and_jobs():
    srv = ComputeWorkerServer(auth_token="secret-tok", host="127.0.0.1", port=0)
    base = srv.start()
    try:
        req = Request(f"{base}/health", headers={"Authorization": "Bearer secret-tok"})
        with urlopen(req, timeout=3) as resp:
            data = json.loads(resp.read().decode("utf-8"))
        assert data["ok"] is True

        job_req = Request(
            f"{base}/jobs",
            data=json.dumps(
                {
                    "kind": "lipsync",
                    "modelId": "latentsync-1.6",
                    "params": {"engine": "latentsync-1.6-512", "local_vram_gb": 8.0},
                }
            ).encode("utf-8"),
            headers={"Authorization": "Bearer secret-tok", "Content-Type": "application/json"},
            method="POST",
        )
        with urlopen(job_req, timeout=3) as resp:
            job_data = json.loads(resp.read().decode("utf-8"))
        assert job_data["outputs"]["plan"]["route"]["route"] == "cloud-gpu"
    finally:
        srv.stop()
