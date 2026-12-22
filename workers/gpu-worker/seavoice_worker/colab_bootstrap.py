"""Zero-touch Cloud GPU bootstrap script injected into Colab / Modal / RunPod sessions."""

from __future__ import annotations

import os
from seavoice_worker.server import ComputeWorkerServer, probe_gpu_telemetry


def boot_remote_worker(port: int = 8890) -> ComputeWorkerServer:
    token = os.environ.get("SEAVOICE_WORKER_TOKEN", "")
    srv = ComputeWorkerServer(auth_token=token, host="0.0.0.0", port=port)
    url = srv.start()
    info = probe_gpu_telemetry()
    print(f"[SeaVoice Cloud GPU] Ready at {url} | GPU={info['gpu_name']} ({info['vram_total_mb']} MB)")
    return srv
