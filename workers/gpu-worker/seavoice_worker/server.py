"""Stateless HTTP Compute Worker for SeaVoice (runs identically on Local CUDA or Tier 3 Cloud GPU)."""

from __future__ import annotations

from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import threading
import time
import uuid

from seavoice_worker.dubbing_pipeline import DubCueSpec, build_incremental_dub_plan, plan_to_dict
from seavoice_worker.lipsync_pipeline import LipSyncJobSpec, ShotSegment, build_lipsync_plan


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

    def __init__(self, auth_token: str = "", host: str = "127.0.0.1", port: int = 8890):
        self.auth_token = auth_token
        self.host = host
        self.port = port
        self._httpd: ThreadingHTTPServer | None = None
        self._thread: threading.Thread | None = None
        self.last_activity = time.monotonic()

    @property
    def url(self) -> str:
        return f"http://{self.host}:{self.port}"

    def start(self) -> str:
        worker = self

        class Handler(BaseHTTPRequestHandler):
            def _authorized(self) -> bool:
                if not worker.auth_token:
                    return True
                hdr = self.headers.get("Authorization", "")
                return hdr == f"Bearer {worker.auth_token}"

            def _json(self, code: int, body: dict) -> None:
                raw = json.dumps(body, ensure_ascii=False).encode("utf-8")
                self.send_response(code)
                self.send_header("Content-Type", "application/json")
                self.send_header("Content-Length", str(len(raw)))
                self.end_headers()
                self.wfile.write(raw)

            def do_GET(self) -> None:
                if not self._authorized():
                    self._json(401, {"error": "unauthorized"})
                    return
                if self.path == "/health":
                    worker.last_activity = time.monotonic()
                    self._json(200, {"ok": True, **probe_gpu_telemetry()})
                    return
                self._json(404, {"error": "not found"})

            def do_POST(self) -> None:
                if not self._authorized():
                    self._json(401, {"error": "unauthorized"})
                    return
                if self.path != "/jobs":
                    self._json(404, {"error": "not found"})
                    return
                worker.last_activity = time.monotonic()
                length = int(self.headers.get("Content-Length", "0"))
                payload = json.loads(self.rfile.read(length).decode("utf-8") or "{}")
                kind = payload.get("kind")
                params = payload.get("params") or {}
                job_id = str(uuid.uuid4())

                if kind == "dub":
                    cues = [DubCueSpec(**c) for c in params.get("cues", [])]
                    plan = build_incremental_dub_plan(
                        Path(params.get("project_dir", "./dub_work")),
                        cues,
                        params.get("cached_fingerprints", {}),
                        keep_music_and_ambience=bool(params.get("keep_music_and_ambience", True)),
                        preview_60s=bool(params.get("preview_60s", False)),
                    )
                    self._json(200, {"job_id": job_id, "outputs": {"plan": plan_to_dict(plan)}})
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
                    self._json(200, {"job_id": job_id, "outputs": {"plan": build_lipsync_plan(spec, shots)}})
                    return

                self._json(200, {"job_id": job_id, "outputs": {"ack": kind}})

            def log_message(self, format: str, *args) -> None:
                return

        self._httpd = ThreadingHTTPServer((self.host, self.port), Handler)
        self.port = int(self._httpd.server_address[1])
        self._thread = threading.Thread(target=self._httpd.serve_forever, daemon=True)
        self._thread.start()
        return self.url

    def stop(self) -> None:
        if self._httpd is not None:
            self._httpd.shutdown()
            self._httpd.server_close()
            self._httpd = None
        if self._thread is not None:
            self._thread.join(timeout=3)
            self._thread = None


if __name__ == "__main__":
    srv = ComputeWorkerServer()
    print(f"SeaVoice GPU Worker listening on {srv.start()}")
    try:
        while True:
            time.sleep(60)
    except KeyboardInterrupt:
        srv.stop()
