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

        st_req = Request(f"{base}/status", headers={"Authorization": "Bearer secret-tok"})
        with urlopen(st_req, timeout=3) as resp:
            st = json.loads(resp.read().decode("utf-8"))
        assert st["ok"] is True
        assert st["jobs_completed"] >= 1
    finally:
        srv.stop()


def test_real_ffmpeg_dubbing_and_lipsync_remux_end_to_end(tmp_path: Path):
    import shutil
    import subprocess
    from seavoice_worker.colab_bootstrap import build_colab_bootstrap_snippet

    ffmpeg = shutil.which("ffmpeg")
    assert ffmpeg is not None, "ffmpeg must be installed on PATH"

    # Generate a real 3-second 30fps test video with sine audio via FFmpeg
    src_mp4 = tmp_path / "sample_30fps.mp4"
    r = subprocess.run(
        [
            ffmpeg,
            "-y",
            "-f", "lavfi", "-i", "color=c=0x268989:s=320x240:r=30:d=3",
            "-f", "lavfi", "-i", "sine=frequency=330:duration=3",
            "-c:v", "libx264", "-pix_fmt", "yuv420p", "-c:a", "aac",
            str(src_mp4),
        ],
        capture_output=True,
        text=True,
        timeout=30,
    )
    assert r.returncode == 0 and src_mp4.is_file()

    srv = ComputeWorkerServer(auth_token="e2e-tok", host="127.0.0.1", port=0)
    base = srv.start()
    try:
        def post_job(kind: str, params: dict) -> dict:
            req = Request(
                f"{base}/jobs",
                data=json.dumps({"kind": kind, "modelId": "omnivoice-gguf", "params": params}).encode("utf-8"),
                headers={"Authorization": "Bearer e2e-tok", "Content-Type": "application/json"},
                method="POST",
            )
            with urlopen(req, timeout=30) as resp:
                return json.loads(resp.read().decode("utf-8"))

        # 1. Real ffprobe & local ingest
        probe_out = post_job("probe", {"source_video": str(src_mp4)})["outputs"]
        assert probe_out["ok"] is True
        assert probe_out["width"] == 320
        assert probe_out["audio_stream_count"] == 1
        ingest_out = post_job("ingest", {"source_video": str(src_mp4), "project_dir": str(tmp_path / "ing")})["outputs"]
        assert ingest_out["ok"] is True and ingest_out["downloaded"] is False

        # 2. Real FFmpeg dubbing execution (Clean Vocal WAV + Ambience + Multi-Track MP4)
        proj = tmp_path / "proj"
        dub_out = post_job(
            "dub_execute",
            {
                "project_dir": str(proj),
                "source_video": str(src_mp4),
                "keep_music_and_ambience": True,
                "target_lang": "fa",
                "allow_system_tts": False,
                "cues": [
                    {
                        "index": 1,
                        "start_sec": 0.2,
                        "end_sec": 1.4,
                        "speaker_id": "Speaker A",
                        "original_text": "Hello",
                        "translated_text": "سلام دنیا",
                    },
                    {
                        "index": 2,
                        "start_sec": 1.6,
                        "end_sec": 2.7,
                        "speaker_id": "Speaker B",
                        "original_text": "Ready",
                        "translated_text": "آماده است",
                    },
                ],
            },
        )["outputs"]
        assert dub_out["ok"] is True
        assert Path(dub_out["clean_vocal_wav"]).is_file()
        assert Path(dub_out["ambience_wav"]).is_file()
        assert Path(dub_out["output_mp4"]).is_file()
        assert dub_out["output_mp4_bytes"] > 1000

        # 3. Real single-cue incremental re-take
        take_out = post_job(
            "tts_take",
            {
                "project_dir": str(proj),
                "allow_system_tts": False,
                "cue": {
                    "index": 1,
                    "start_sec": 0.2,
                    "end_sec": 1.4,
                    "speaker_id": "Speaker A",
                    "original_text": "Hello",
                    "translated_text": "سلام جدید",
                },
            },
        )["outputs"]
        assert take_out["ok"] is True
        assert Path(take_out["take_path"]).is_file()
        assert isinstance(take_out.get("audio_wav_b64"), str) and len(take_out["audio_wav_b64"]) > 64

        # 4. Real Stage-3 Lip-Sync 25fps normalize + clean vocal + ambience remux
        ls_mp4 = proj / "output" / "final_lipsync.mp4"
        ls_out = post_job(
            "lipsync_execute",
            {
                "project_dir": str(proj),
                "source_video": str(src_mp4),
                "clean_vocal_wav": dub_out["clean_vocal_wav"],
                "ambience_wav": dub_out["ambience_wav"],
                "output_video": str(ls_mp4),
                "engine": "musetalk-1.5-realtime",
                "target_fps": 25,
                "target_lang": "fa",
                "shots": [
                    {"shot_id": 1, "start_sec": 0.0, "end_sec": 3.0, "speaker_id": "Speaker A", "frontal_face_score": 0.95}
                ],
            },
        )["outputs"]
        assert ls_out["ok"] is True
        assert ls_out["executed_remux"] is True
        assert ls_mp4.is_file()
        # Verify normalized output video really has 25fps
        norm_probe = post_job("probe", {"source_video": ls_out["normalized_video"]})["outputs"]
        assert abs(norm_probe["fps"] - 25.0) < 0.2

        snippet = build_colab_bootstrap_snippet("tok-123", idle_minutes=12)
        assert "SEAVOICE_WORKER_TOKEN" in snippet and "cloudflared" in snippet
    finally:
        srv.stop()


def test_phase7_real_neural_engines_silero_vad_rapidocr_opencv_and_diarization(tmp_path: Path):
    import base64
    import math
    import shutil
    import subprocess
    import wave
    import cv2
    import numpy as np
    from seavoice_worker.neural_engines import (
        analyze_video_shots_opencv,
        diarize_cues_acoustic,
        probe_neural_capabilities,
    )

    caps = probe_neural_capabilities()
    assert caps["silero_vad_onnx"] is True
    assert caps["rapidocr"] is True
    assert caps["demucs"] is True
    assert caps["opencv"] is True
    assert caps["edge_tts"] is True

    # 1. Build a synthetic WAV with 2 acoustically distinct voices (180Hz vs 740Hz) for real diarization + Silero VAD
    wav_path = tmp_path / "two_speakers.wav"
    sr = 16000
    pcm = bytearray()
    for sec_idx in range(3):
        freq = 180.0 if sec_idx != 1 else 740.0
        for i in range(sr):
            val = int(12000 * math.sin(2.0 * math.pi * freq * (i / sr)))
            pcm.extend(val.to_bytes(2, "little", signed=True))
    with wave.open(str(wav_path), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(bytes(pcm))

    cues = [
        {"index": 1, "start_sec": 0.0, "end_sec": 0.9, "speaker_id": "Speaker A", "original_text": "One"},
        {"index": 2, "start_sec": 1.0, "end_sec": 1.9, "speaker_id": "Speaker A", "original_text": "Two"},
        {"index": 3, "start_sec": 2.0, "end_sec": 2.9, "speaker_id": "Speaker A", "original_text": "Three"},
    ]
    diarized = diarize_cues_acoustic(wav_path, cues)
    assert diarized[0]["speaker_id"] == diarized[2]["speaker_id"]
    assert diarized[1]["speaker_id"] != diarized[0]["speaker_id"]

    # 2. Render a real text image via OpenCV and verify RapidOCR ONNX + Silero VAD v6 ONNX via HTTP worker
    img = np.full((120, 420, 3), 255, dtype=np.uint8)
    cv2.putText(img, "SEAVOICE OCR", (22, 78), cv2.FONT_HERSHEY_SIMPLEX, 1.4, (10, 10, 10), 3, cv2.LINE_AA)
    ok_enc, png_buf = cv2.imencode(".png", img)
    assert ok_enc
    img_b64 = base64.b64encode(png_buf.tobytes()).decode("ascii")
    wav_b64 = base64.b64encode(wav_path.read_bytes()).decode("ascii")

    srv = ComputeWorkerServer(auth_token="p7-tok", host="127.0.0.1", port=0)
    base = srv.start()
    try:
        def post_job(kind: str, params: dict) -> dict:
            req = Request(
                f"{base}/jobs",
                data=json.dumps({"kind": kind, "modelId": kind, "params": params}).encode("utf-8"),
                headers={"Authorization": "Bearer p7-tok", "Content-Type": "application/json"},
                method="POST",
            )
            with urlopen(req, timeout=30) as resp:
                return json.loads(resp.read().decode("utf-8"))

        vad_out = post_job("vad", {"audio_wav_b64": wav_b64, "threshold": 0.35})["outputs"]
        assert vad_out["ok"] is True
        assert vad_out["model"] == "silero_vad_v6.onnx"

        ocr_out = post_job("rapidocr", {"image_b64": img_b64})["outputs"]
        assert ocr_out["ok"] is True
        assert "SEAVOICE" in ocr_out["ocr_text"].upper()

        # 3. Verify OpenCV shot analyzer on real FFmpeg MP4
        ffmpeg = shutil.which("ffmpeg")
        vid = tmp_path / "shots.mp4"
        subprocess.run(
            [ffmpeg, "-y", "-f", "lavfi", "-i", "color=c=0x1e5c5c:s=320x240:r=25:d=2", "-c:v", "libx264", "-pix_fmt", "yuv420p", str(vid)],
            capture_output=True,
            timeout=20,
        )
        shots = analyze_video_shots_opencv(vid)
        assert len(shots) >= 1
    finally:
        srv.stop()
