"""Local & Cloud CUDA ASR Engine for SeaVoice GPU Worker.
Supports:
- faster-whisper (CTranslate2 CUDA float16 / CPU int8) with vocabulary initial_prompt & Silero VAD
- FunASR SenseVoiceSmall (CUDA/CPU)
Strict single-model VRAM discipline: loading a new model evicts any previous model first and runs
gc.collect() + torch.cuda.empty_cache() so VRAM never leaks across model switches.
"""

from __future__ import annotations

import base64
import gc
import importlib.util
import io
import re
import tempfile
import threading
import time
import wave
from pathlib import Path
from typing import Any


def _release_gpu_memory() -> None:
    gc.collect()
    try:
        import torch

        if torch.cuda.is_available():
            torch.cuda.synchronize()
            torch.cuda.empty_cache()
            if hasattr(torch.cuda, "ipc_collect"):
                torch.cuda.ipc_collect()
    except Exception:
        pass


class AsrRuntimeCache:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._models: dict[str, Any] = {}
        self._last_error: str | None = None

    def loaded_models(self) -> list[str]:
        with self._lock:
            return list(self._models.keys())

    def last_error(self) -> str | None:
        with self._lock:
            return self._last_error

    def available_backends(self) -> list[str]:
        out: list[str] = []
        for mod, name in (
            ("faster_whisper", "faster-whisper"),
            ("funasr", "funasr-sensevoice"),
            ("transformers", "transformers-anime-whisper"),
        ):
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

    def unload_all(self) -> list[str]:
        """Evict all cached ASR models from RAM/VRAM cleanly to prevent memory leaks."""
        with self._lock:
            removed = list(self._models.keys())
            self._models.clear()
        if removed:
            _release_gpu_memory()
        return removed

    def unload_model(self, model_id: str | None = None) -> list[str]:
        if not model_id:
            return self.unload_all()
        with self._lock:
            keys = [k for k in self._models if k == model_id or k.endswith(f":{model_id}")]
            for k in keys:
                del self._models[k]
        if keys:
            _release_gpu_memory()
        return keys

    @staticmethod
    def _find_native_asr_dir(model_id: str, required_names: tuple[str, ...]) -> str | None:
        """Locate model downloaded by SeaVoice's native Rust resumable downloader (`%LOCALAPPDATA%/SeaVoice/models/asr/<id>`)."""
        import os

        local_app = os.environ.get("LOCALAPPDATA")
        if local_app:
            p = Path(local_app) / "SeaVoice" / "models" / "asr" / model_id
            if p.is_dir() and any((p / fn).is_file() for fn in required_names):
                return str(p)
        return None

    def _get_faster_whisper(self, model_name: str):
        key = f"fw:{model_name}"
        with self._lock:
            if key in self._models:
                return self._models[key]
            # Evict any other loaded ASR model before loading the new one (prevents VRAM stacking/leaks)
            if self._models:
                self._models.clear()
                _release_gpu_memory()

        from faster_whisper import WhisperModel

        device, compute_type = self._cuda_device()
        native_local = self._find_native_asr_dir(model_name, ("model.bin",))
        if native_local:
            mapped = native_local
        else:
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
            self._last_error = None
        return model

    @staticmethod
    def _find_local_sensevoice_dir() -> str | None:
        """Locate already-downloaded SenseVoiceSmall snapshot on disk so boot is instant & offline."""
        native = AsrRuntimeCache._find_native_asr_dir("sensevoice-small", ("model.pt",))
        if native:
            return native
        candidates: list[Path] = []
        home = Path.home()
        candidates.append(home / ".cache" / "huggingface" / "hub" / "models--FunAudioLLM--SenseVoiceSmall" / "snapshots")
        here = Path(__file__).resolve()
        for anc in list(here.parents)[:6]:
            candidates.append(
                anc / "LiveTranslate" / "models" / "huggingface" / "hub" / "models--FunAudioLLM--SenseVoiceSmall" / "snapshots"
            )
            candidates.append(
                anc / "models" / "huggingface" / "hub" / "models--FunAudioLLM--SenseVoiceSmall" / "snapshots"
            )
        for snap_root in candidates:
            if snap_root.is_dir():
                for child in sorted(snap_root.iterdir(), reverse=True):
                    if child.is_dir() and (child / "model.pt").is_file():
                        return str(child)
        return None

    def _get_sensevoice(self):
        key = "sv:sensevoice-small"
        with self._lock:
            if key in self._models:
                return self._models[key]
            if self._models:
                self._models.clear()
                _release_gpu_memory()

        from funasr import AutoModel

        device, _ = self._cuda_device()
        local_dir = self._find_local_sensevoice_dir()
        if local_dir:
            model = AutoModel(
                model=local_dir,
                device=f"{device}:0" if device == "cuda" else "cpu",
                disable_update=True,
            )
        else:
            model = AutoModel(
                model="FunAudioLLM/SenseVoiceSmall",
                device=f"{device}:0" if device == "cuda" else "cpu",
                hub="hf",
                disable_update=True,
            )
        with self._lock:
            self._models[key] = model
            self._last_error = None
        return model

    def _get_anime_whisper(self):
        """Dedicated litagin/anime-whisper loader (Transformers FP16 on CUDA) for Japanese anime & VTubers."""
        key = "aw:anime-whisper"
        with self._lock:
            if key in self._models:
                return self._models[key]
            if self._models:
                self._models.clear()
                _release_gpu_memory()

        import torch
        from transformers import pipeline as hf_pipeline

        device, _ = self._cuda_device()
        torch_dtype = torch.float16 if device == "cuda" else torch.float32
        native_aw = self._find_native_asr_dir("anime-whisper", ("model.safetensors", "pytorch_model.bin", "model.bin"))
        pipe = hf_pipeline(
            "automatic-speech-recognition",
            model=native_aw or "litagin/anime-whisper",
            device=0 if device == "cuda" else -1,
            torch_dtype=torch_dtype,
        )
        with self._lock:
            self._models[key] = pipe
            self._last_error = None
        return pipe

    def load_model(self, model_id: str) -> dict[str, Any]:
        """Explicitly pre-load an ASR model into VRAM so UI can show real load status & errors."""
        t0 = time.perf_counter()
        backends = self.available_backends()
        if not backends:
            msg = "No local ASR backend installed in worker Python (need faster-whisper or funasr)"
            with self._lock:
                self._last_error = msg
            raise RuntimeError(msg)

        try:
            if model_id == "sensevoice-small" and "funasr-sensevoice" in backends:
                self._get_sensevoice()
                backend = "funasr-sensevoice"
            elif model_id == "anime-whisper" and "transformers-anime-whisper" in backends:
                self._get_anime_whisper()
                backend = "transformers-anime-whisper"
            elif "faster-whisper" in backends:
                self._get_faster_whisper(model_id)
                backend = "faster-whisper"
            elif "funasr-sensevoice" in backends:
                self._get_sensevoice()
                backend = "funasr-sensevoice"
            else:
                raise RuntimeError(f"Requested ASR model '{model_id}' has no matching backend installed")
        except Exception as exc:
            with self._lock:
                self._last_error = str(exc)
            raise

        device, compute_type = self._cuda_device()
        return {
            "ok": True,
            "model_id": model_id,
            "backend": backend,
            "device": device,
            "compute_type": compute_type,
            "loaded_models": self.loaded_models(),
            "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        }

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
            # Optional Silero VAD v6 ONNX speech-density gate (drops pure music/noise segments before ASR!)
            try:
                from seavoice_worker.neural_engines import SileroVadOnnxEngine
                if not hasattr(self, "_vad_gate"):
                    self._vad_gate = SileroVadOnnxEngine()
                vad_res = self._vad_gate.analyze_wav_b64(audio_wav_b64, threshold=0.35)
                if vad_res.get("ok") and vad_res.get("backend") == "silero-vad-v6-onnx":
                    if vad_res.get("speech_ratio", 1.0) < 0.12 and duration_sec >= 1.2:
                        return {
                            "text": "",
                            "language": language or "auto",
                            "duration_sec": duration_sec,
                            "backend": "silero-vad-filtered",
                            "model_id": model_id,
                            "elapsed_ms": int((time.perf_counter() - t0) * 1000),
                            "speech_ratio": vad_res.get("speech_ratio", 0.0),
                        }
            except Exception:
                pass

            backends = self.available_backends()
            if model_id == "sensevoice-small" and "funasr-sensevoice" in backends:
                model = self._get_sensevoice()
                lang_arg = "auto" if not language else language
                res = model.generate(input=str(tmp_path), language=lang_arg, use_itn=True)
                raw_txt = (res[0].get("text", "") if res else "") or ""
                # Strip SenseVoice special tags like <|en|><|NEUTRAL|><|Speech|>
                detected = lang_arg
                tag_m = re.search(r"<\|([a-z]{2})\|>", raw_txt)
                if tag_m:
                    detected = tag_m.group(1)
                text = re.sub(r"<\|[^|]+\|>", "", raw_txt).strip()
                elapsed_ms = int((time.perf_counter() - t0) * 1000)
                return {
                    "text": text,
                    "language": detected,
                    "duration_sec": duration_sec,
                    "backend": "funasr-sensevoice",
                    "model_id": model_id,
                    "elapsed_ms": elapsed_ms,
                }

            if model_id == "anime-whisper" and "transformers-anime-whisper" in backends:
                pipe = self._get_anime_whisper()
                gen_kwargs: dict[str, Any] = {
                    "language": "Japanese",
                    "no_repeat_ngram_size": 5,
                    "repetition_penalty": 1.0,
                }
                res = pipe(str(tmp_path), generate_kwargs=gen_kwargs)
                text = (res.get("text", "") if isinstance(res, dict) else "").strip()
                elapsed_ms = int((time.perf_counter() - t0) * 1000)
                return {
                    "text": text,
                    "language": "ja",
                    "duration_sec": duration_sec,
                    "backend": "transformers-anime-whisper",
                    "model_id": model_id,
                    "elapsed_ms": elapsed_ms,
                }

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
        except Exception as exc:
            with self._lock:
                self._last_error = str(exc)
            raise
        finally:
            try:
                tmp_path.unlink(missing_ok=True)
            except Exception:
                pass
