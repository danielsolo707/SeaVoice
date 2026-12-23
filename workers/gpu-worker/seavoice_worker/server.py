"""Stateless HTTP Compute Worker for SeaVoice (runs identically on Local CUDA or Tier 3 Cloud GPU).
Supports:
- GET  /health    : live GPU telemetry (RTX/T4/L4/A100 VRAM), loaded ASR models, available backends
- GET  /status    : worker uptime, idle seconds, auto-idle limit, job count
- POST /shutdown  : graceful stop (for Tier 3 Cloud GPU auto-shutdown / budget guard)
- POST /jobs      : asr | probe | dub | dub_execute | tts_take | lipsync | lipsync_execute
"""

from __future__ import annotations

import argparse
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import threading
import time
import uuid

from seavoice_worker.asr_engine import AsrRuntimeCache
from seavoice_worker.dubbing_pipeline import DubCueSpec, build_incremental_dub_plan, plan_to_dict
from seavoice_worker.lipsync_pipeline import LipSyncJobSpec, ShotSegment, build_lipsync_plan
from seavoice_worker.media_executor import (
    _synthesize_cue_take,
    execute_dubbing_job,
    execute_lipsync_job,
    extract_and_transcribe_cues,
    find_ffmpeg,
    ingest_media_source,
    probe_media,
    read_wav_as_b64,
)
from seavoice_worker.neural_engines import (
    RapidOcrEngine,
    SileroVadOnnxEngine,
    analyze_video_shots_opencv,
    probe_neural_capabilities,
)


def probe_gpu_telemetry() -> dict:
    try:
        import torch

        if torch.cuda.is_available():
            props = torch.cuda.get_device_properties(0)
            free_b, total_b = torch.cuda.mem_get_info(0)
            return {
                "gpu_name": props.name,
                "vram_total_mb": int(total_b // (1024 * 1024)),
                "vram_free_mb": int(free_b // (1024 * 1024)),
                "backend": "cuda",
            }
    except Exception:
        pass
    return {"gpu_name": "CPU / Fallback", "vram_total_mb": 0, "vram_free_mb": 0, "backend": "cpu"}


class ComputeWorkerServer:
    """Zero-dependency HTTP Compute Worker compatible with SeaVoice CloudGpuBridge & Local Daemon."""

    def __init__(
        self,
        auth_token: str = "",
        host: str = "127.0.0.1",
        port: int = 8890,
        idle_shutdown_sec: int = 0,
    ):
        self.auth_token = auth_token
        self.host = host
        self.port = port
        self.idle_shutdown_sec = idle_shutdown_sec
        self._httpd: ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self.started_at = time.monotonic()
        self.last_activity = time.monotonic()
        self.jobs_completed = 0
        self.asr = AsrRuntimeCache()
        self.vad = SileroVadOnnxEngine()
        self.rapidocr = RapidOcrEngine()

    @property
    def url(self) -> str:
        return f"http://{self.host}:{self.port}"

    def start(self) -> str:
        worker = self
        ffmpeg_path, ffprobe_path = find_ffmpeg()

        class Handler(BaseHTTPRequestHandler):
            def _authorized(self) -> bool:
                if not worker.auth_token:
                    return True
                hdr = self.headers.get("Authorization", "")
                return hdr == f"Bearer {worker.auth_token}"

            def _json(self, code: int, body: dict) -> None:
                raw = json.dumps(body, ensure_ascii=False).encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", "application/json; charset=utf-8")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self) -> None:
                if not self._authorized():
                    self._json(401, {"error": "unauthorized"})
                    return
                if self.path == "/health":
                    worker.last_activity = time.monotonic()
                    gpu = probe_gpu_telemetry()
                    v_tot = gpu.get("vram_total_mb", 0)
                    v_free = gpu.get("vram_free_mb", 0)
                    self._json(
                        200,
                        {
                            "ok": True,
                            **gpu,
                            "vram_used_mb": max(0, v_tot - v_free),
                            "asr_backends": worker.asr.available_backends(),
                            "loaded_models": worker.asr.loaded_models(),
                            "last_error": worker.asr.last_error(),
                            "ffmpeg": bool(ffmpeg_path),
                            "ffprobe": bool(ffprobe_path),
                            "neural": probe_neural_capabilities(),
                        },
                    )
                    return
                if self.path == "/status":
                    now = time.monotonic()
                    self._json(
                        200,
                        {
                            "ok": True,
                            "uptime_sec": round(now - worker.started_at, 1),
                            "idle_sec": round(now - worker.last_activity, 1),
                            "idle_shutdown_sec": worker.idle_shutdown_sec,
                            "jobs_completed": worker.jobs_completed,
                            **probe_gpu_telemetry(),
                        },
                    )
                    return
                self._json(404, {"error": "not found"})

            def do_POST(self) -> None:
                if not self._authorized():
                    self._json(401, {"error": "unauthorized"})
                    return
                if self.path == "/shutdown":
                    self._json(200, {"ok": True, "stopping": True})
                    threading.Thread(target=worker.stop, daemon=True).start()
                    return
                if self.path != "/jobs":
                    self._json(404, {"error": "not found"})
                    return
                worker.last_activity = time.monotonic()
                length = int(self.headers.get("Content-Length", "0"))
                payload = json.loads(self.rfile.read(length).decode("utf-8") or "{}")
                kind = payload.get("kind")
                model_id = payload.get("modelId") or payload.get("model_id") or "whisper-large-v3-turbo"
                params = payload.get("params") or {}
                job_id = str(uuid.uuid4())

                try:
                    if kind == "asr_load":
                        out = worker.asr.load_model(model_id)
                        gpu = probe_gpu_telemetry()
                        v_tot = gpu.get("vram_total_mb", 0)
                        v_free = gpu.get("vram_free_mb", 0)
                        out["vram_total_mb"] = v_tot
                        out["vram_free_mb"] = v_free
                        out["vram_used_mb"] = max(0, v_tot - v_free)
                        self._json(200, {"job_id": job_id, "status": "done", "outputs": out})
                        return
                    if kind == "asr_unload":
                        removed = worker.asr.unload_model(params.get("model_id"))
                        gpu = probe_gpu_telemetry()
                        v_tot = gpu.get("vram_total_mb", 0)
                        v_free = gpu.get("vram_free_mb", 0)
                        self._json(
                            200,
                            {
                                "job_id": job_id,
                                "status": "done",
                                "outputs": {
                                    "ok": True,
                                    "unloaded": removed,
                                    "loaded_models": worker.asr.loaded_models(),
                                    "vram_total_mb": v_tot,
                                    "vram_free_mb": v_free,
                                    "vram_used_mb": max(0, v_tot - v_free),
                                },
                            },
                        )
                        return
                    if kind == "asr":
                        b64 = params.get("audio_wav_b64", "")
                        out = worker.asr.transcribe_wav_b64(
                            b64,
                            model_id=model_id,
                            language=params.get("language", "auto"),
                            prompt=params.get("prompt", ""),
                        )
                        worker.jobs_completed += 1
                        self._json(200, {"job_id": job_id, "outputs": out})
                        return

                    if kind == "vad":
                        out = worker.vad.analyze_wav_b64(
                            params.get("audio_wav_b64", ""),
                            threshold=float(params.get("threshold", 0.35)),
                        )
                        worker.jobs_completed += 1
                        self._json(200, {"job_id": job_id, "outputs": out})
                        return

                    if kind == "rapidocr":
                        out = worker.rapidocr.recognize_image_b64(params.get("image_b64", ""))
                        worker.jobs_completed += 1
                        self._json(200 if out.get("ok") else 400, {"job_id": job_id, "outputs": out})
                        return

                    if kind == "shots":
                        shots = analyze_video_shots_opencv(Path(params.get("source_video", "")))
                        worker.jobs_completed += 1
                        self._json(200, {"job_id": job_id, "outputs": {"ok": True, "shots": shots}})
                        return

                    if kind == "probe":
                        info = probe_media(params.get("source_video", ""))
                        worker.jobs_completed += 1
                        self._json(200, {"job_id": job_id, "outputs": info})
                        return

                    if kind == "ingest":
                        info = ingest_media_source(
                            str(params.get("source_video", "")),
                            Path(params.get("project_dir", "./dub_work")),
                        )
                        worker.jobs_completed += 1
                        self._json(200 if info.get("ok") else 400, {"job_id": job_id, "outputs": info})
                        return

                    if kind == "transcribe_video":
                        res = extract_and_transcribe_cues(
                            str(params.get("source_video", "")),
                            Path(params.get("project_dir", "./dub_work")),
                            worker.asr,
                            model_id=model_id,
                            language=str(params.get("language", "auto")),
                            prompt=str(params.get("prompt", "")),
                        )
                        worker.jobs_completed += 1
                        self._json(200 if res.get("ok") else 500, {"job_id": job_id, "outputs": res})
                        return

                    if kind == "dub":
                        cues = [DubCueSpec(**c) for c in params.get("cues", [])]
                        plan = build_incremental_dub_plan(
                            Path(params.get("project_dir", "./dub_work")),
                            cues,
                            params.get("cached_fingerprints", {}),
                            keep_music_and_ambience=bool(params.get("keep_music_and_ambience", True)),
                            preview_60s=bool(params.get("preview_60s", False)),
                        )
                        worker.jobs_completed += 1
                        self._json(200, {"job_id": job_id, "outputs": {"plan": plan_to_dict(plan)}})
                        return

                    if kind == "dub_execute":
                        cues = [DubCueSpec(**c) for c in params.get("cues", [])]
                        raw_fp = params.get("cached_fingerprints") or {}
                        fp_map = {int(k): str(v) for k, v in raw_fp.items()}
                        res = execute_dubbing_job(
                            project_dir=Path(params.get("project_dir", "./dub_work")),
                            source_video=params.get("source_video"),
                            cues=cues,
                            cached_fingerprints=fp_map,
                            keep_music_and_ambience=bool(params.get("keep_music_and_ambience", True)),
                            preview_60s=bool(params.get("preview_60s", False)),
                            target_lang=str(params.get("target_lang", "fa")),
                            allow_system_tts=bool(params.get("allow_system_tts", True)),
                        )
                        worker.jobs_completed += 1
                        self._json(200 if res.get("ok") else 500, {"job_id": job_id, "outputs": res})
                        return

                    if kind == "tts_take":
                        cue = DubCueSpec(**params["cue"])
                        pdir = Path(params.get("project_dir", "./dub_work"))
                        take_path = pdir / "takes" / f"cue_{cue.index:04d}_take_{uuid.uuid4().hex[:6]}.wav"
                        info = _synthesize_cue_take(
                            cue,
                            take_path,
                            allow_system_tts=bool(params.get("allow_system_tts", True)),
                        )
                        worker.jobs_completed += 1
                        self._json(
                            200,
                            {
                                "job_id": job_id,
                                "outputs": {
                                    "ok": True,
                                    "cue_index": cue.index,
                                    "take_path": str(take_path),
                                    "audio_wav_b64": read_wav_as_b64(take_path),
                                    **info,
                                },
                            },
                        )
                        return

                    if kind == "lipsync":
                        spec = LipSyncJobSpec(
                            source_video=params.get("source_video", "in.mp4"),
                            clean_vocal_wav=params.get("clean_vocal_wav", "vocals.wav"),
                            ambience_wav=params.get("ambience_wav"),
                            output_video=params.get("output_video", "out_lipsync.mp4"),
                            engine=params.get("engine", "musetalk-1.5-realtime"),
                            target_fps=int(params.get("target_fps", 25)),
                            bbox_shift=int(params.get("bbox_shift", 0)),
                            local_vram_gb=float(params.get("local_vram_gb", 8.0)),
                        )
                        shots = [ShotSegment(**s) for s in params.get("shots", [])]
                        worker.jobs_completed += 1
                        self._json(200, {"job_id": job_id, "outputs": {"plan": build_lipsync_plan(spec, shots)}})
                        return

                    if kind == "lipsync_execute":
                        spec = LipSyncJobSpec(
                            source_video=params.get("source_video", "in.mp4"),
                            clean_vocal_wav=params.get("clean_vocal_wav", "vocals.wav"),
                            ambience_wav=params.get("ambience_wav"),
                            output_video=params.get("output_video", "out_lipsync.mp4"),
                            engine=params.get("engine", "musetalk-1.5-realtime"),
                            target_fps=int(params.get("target_fps", 25)),
                            bbox_shift=int(params.get("bbox_shift", 0)),
                            local_vram_gb=float(params.get("local_vram_gb", 8.0)),
                        )
                        shots = [ShotSegment(**s) for s in params.get("shots", [])]
                        res = execute_lipsync_job(
                            spec=spec,
                            shots=shots,
                            project_dir=Path(params.get("project_dir", "./dub_work")),
                            target_lang=str(params.get("target_lang", "fa")),
                        )
                        worker.jobs_completed += 1
                        self._json(200 if res.get("ok") else 500, {"job_id": job_id, "outputs": res})
                        return

                    worker.jobs_completed += 1
                    self._json(200, {"job_id": job_id, "outputs": {"ack": kind}})
                except Exception as exc:
                    self._json(500, {"job_id": job_id, "error": str(exc)})

            def log_message(self, format: str, *args) -> None:
                return

        self._httpd = ThreadingHTTPServer((self.host, self.port), Handler)
        self.port = int(self._httpd.server_address[1])
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()

        if self.idle_shutdown_sec > 0:
            def _idle_watchdog() -> None:
                while self._httpd is not None:
                    time.sleep(5)
                    if time.monotonic() - self.last_activity >= self.idle_shutdown_sec:
                        self.stop()
                        break

            threading.Thread(target=_idle_watchdog, daemon=True).start()

        return self.url

    def stop(self) -> None:
        if self._httpd is not None:
            try:
                self._httpd.shutdown()
                self._httpd.server_close()
            except Exception:
                pass
            self._httpd = None
        if self._thread is not None and threading.current_thread() is not self._thread:
            self._thread.join(timeout=3)
            self._thread = None


if __name__ == "__main__":
    ap = argparse.ArgumentParser(description="SeaVoice Local / Cloud GPU Compute Worker")
    ap.add_argument("--host", default="127.0.0.1")
    ap.add_argument("--port", type=int, default=8890)
    ap.add_argument("--token", default="")
    ap.add_argument("--idle-shutdown-sec", type=int, default=0)
    args = ap.parse_args()

    srv = ComputeWorkerServer(
        auth_token=args.token,
        host=args.host,
        port=args.port,
        idle_shutdown_sec=args.idle_shutdown_sec,
    )
    print(f"SeaVoice GPU Worker listening on {srv.start()}", flush=True)
    try:
        while srv._httpd is not None:
            time.sleep(1)
    except KeyboardInterrupt:
        srv.stop()
