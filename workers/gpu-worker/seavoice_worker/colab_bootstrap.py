"""Zero-touch Cloud GPU bootstrap generator & runner for Google Colab / Modal / RunPod sessions."""

from __future__ import annotations

import os
from seavoice_worker.server import ComputeWorkerServer, probe_gpu_telemetry


def build_colab_bootstrap_snippet(token: str, idle_minutes: int = 10, port: int = 8890) -> str:
    """Return a zero-copy-friction Colab cell snippet that boots SeaVoice GPU Worker with auto-idle shutdown."""
    idle_sec = max(120, int(idle_minutes) * 60)
    return (
        "# SeaVoice Tier-3 One-Click Cloud GPU Worker\n"
        "!pip -q install faster-whisper soundfile\n"
        f"import os; os.environ['SEAVOICE_WORKER_TOKEN'] = {token!r}\n"
        f"os.environ['SEAVOICE_IDLE_SHUTDOWN_SEC'] = '{idle_sec}'\n"
        "# Expose worker securely via cloudflared quick tunnel & paste URL into SeaVoice Tier 3\n"
        "!wget -q -O /usr/local/bin/cloudflared https://github.com/cloudflare/cloudflared/releases/latest/download/cloudflared-linux-amd64 && chmod +x /usr/local/bin/cloudflared\n"
        f"!python -m seavoice_worker.server --host 0.0.0.0 --port {port} --token $SEAVOICE_WORKER_TOKEN --idle-shutdown-sec {idle_sec} &\n"
        f"!cloudflared tunnel --url http://127.0.0.1:{port}\n"
    )


def boot_remote_worker(port: int = 8890) -> ComputeWorkerServer:
    token = os.environ.get("SEAVOICE_WORKER_TOKEN", "")
    idle_sec = int(os.environ.get("SEAVOICE_IDLE_SHUTDOWN_SEC", "600"))
    srv = ComputeWorkerServer(auth_token=token, host="0.0.0.0", port=port, idle_shutdown_sec=idle_sec)
    url = srv.start()
    info = probe_gpu_telemetry()
    print(f"[SeaVoice Cloud GPU] Ready at {url} | GPU={info['gpu_name']} ({info['vram_total_mb']} MB)")
    return srv
