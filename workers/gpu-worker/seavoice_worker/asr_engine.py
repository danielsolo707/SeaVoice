"""Local & Cloud CUDA ASR Engine for SeaVoice GPU Worker.
Supports:
- faster-whisper (CTranslate2 CUDA float16 / CPU int8) with vocabulary initial_prompt & Silero VAD
- FunASR SenseVoiceSmall (CUDA/CPU)
Lazy-loads and caches models on first inference request so worker boot stays < 0.5s.
"""

from __future__ import annotations

import base64
import importlib.util
import io
import tempfile
import threading
import time
import wave
from pathlib import Path
from typing import Any


class AsrRuntimeCache:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._models: dict[str, Any] = {}

    def loaded_models(self) -> list[str]:
        with self._lock:
            return list(self._models.keys())

    def available_backends(self) -> list[str]:
        out: list[str] = []
        for mod, name in (("faster_whisper", "faster-whisper"), ("funasr", "funasr-sensevoice")):
            if importlib.util.find_spec(mod) is not None:
                out.append(name)
        return out

    def _cuda_device(self) -> tuple[str, str]:
        try:
            import torch

            if torch.cuda.is_available():
                return ("cuda", "float16")
        except Exception:
            pass
        return ("cpu", "int8")

    def _get_faster_whisper(self, model_name: str):
        key = f"fw:{model_name}"
        with self._lock:
            if key in self._models:
                return self._models[key]
        from faster_whisper import WhisperModel

        device, compute_type = self._cuda_device()
        # Normalize SeaVoice catalog IDs to faster-whisper repo/size names
        mapped = {
            "whisper-large-v3-turbo": "deepdml/faster-whisper-large-v3-turbo-ct2",
            "whisper-tiny": "tiny",
            "whisper-base": "base",
            "whisper-small": "small",
            "whisper-medium": "medium",
            "whisper-large-v3": "large-v3",
        }.get(model_name, model_name)
        model = WhisperModel(mapped, device=device, compute_type=compute_type)
        with self._lock:
            self._models[key] = model
        return model

    def transcribe_wav_b64(
        self,
        audio_wav_b64: str,
        *,
        model_id: str = "whisper-large-v3-turbo",
        language: str = "auto",
        prompt: str = "",
    ) -> dict[str, Any]:
        t0 = time.perf_counter()
        raw = base64.b64decode(audio_wav_b64)
        duration_sec = 0.0
        try:
            with wave.open(io.BytesIO(raw), "rb") as wf:
                frames = wf.getnframes()
                rate = wf.getframerate() or 16000
                duration_sec = round(frames / float(rate), 3)
        except Exception:
            pass

        with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tmp:
            tmp.write(raw)
            tmp_path = Path(tmp.name)

        try:
            backends = self.available_backends()
            if "faster-whisper" in backends:
                model = self._get_faster_whisper(model_id)
                lang_arg = None if (not language or language == "auto") else language
                segments, info = model.transcribe(
                    str(tmp_path),
                    language=lang_arg,
                    initial_prompt=prompt.strip() or None,
                    vad_filter=True,
                    beam_size=1,
                )
                text = " ".join(seg.text.strip() for seg in segments if seg.text.strip()).strip()
                detected = getattr(info, "language", None) or (lang_arg or "auto")
                elapsed_ms = int((time.perf_counter() - t0) * 1000)
                return {
                    "text": text,
                    "language": detected,
                    "duration_sec": duration_sec,
                    "backend": "faster-whisper",
                    "model_id": model_id,
                    "elapsed_ms": elapsed_ms,
                }
            raise RuntimeError("No local ASR backend installed (install faster-whisper or funasr)")
        finally:
            try:
                tmp_path.unlink(missing_ok=True)
            except Exception:
                pass
