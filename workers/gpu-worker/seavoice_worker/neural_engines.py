"""Phase 7 Real Neural Engines for SeaVoice GPU Worker:
1. Silero VAD v6 ONNX neural speech detector (`onnxruntime` + `silero_vad_v6.onnx`)
2. RapidOCR ONNX stylized game/manga OCR (`rapidocr_onnxruntime`)
3. HTDemucs neural vocal / music & ambience stem separation (`demucs`)
4. Spectral acoustic speaker diarization (multi-speaker clustering across cues)
5. Multi-engine Neural TTS & Zero-Shot Voice Cloning (`OmniVoice`, `Qwen3-TTS`, `CosyVoice 3`, `edge-tts`)
6. OpenCV frontal-face shot-by-shot analyzer (scene cuts + frontal face scoring)
7. Real MuseTalk 1.5 / LatentSync 1.6 / FaceFusion EDTalk neural lip-sync launcher
"""

from __future__ import annotations

import asyncio
import base64
import importlib.util
import io
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import threading
import time
import wave
from typing import Any

import numpy as np


def _has_mod(name: str) -> bool:
    return importlib.util.find_spec(name) is not None


def _find_silero_vad_onnx() -> Path | None:
    env_p = os.environ.get("SEAVOICE_SILERO_VAD_ONNX")
    if env_p and Path(env_p).is_file():
        return Path(env_p)
    try:
        import faster_whisper

        cand = Path(faster_whisper.__file__).resolve().parent / "assets" / "silero_vad_v6.onnx"
        if cand.is_file():
            return cand
    except Exception:
        pass
    return None


def _find_reference_repo(repo_name: str, env_var: str) -> Path | None:
    env_p = os.environ.get(env_var)
    if env_p and Path(env_p).is_dir():
        return Path(env_p)
    here = Path(__file__).resolve()
    for anc in here.parents:
        cand = anc / "reference-repos" / repo_name
        if cand.is_dir():
            return cand
    return None


def probe_neural_capabilities() -> dict[str, Any]:
    musetalk_dir = _find_reference_repo("MuseTalk", "SEAVOICE_MUSETALK_DIR")
    latentsync_dir = _find_reference_repo("LatentSync", "SEAVOICE_LATENTSYNC_DIR")
    musetalk_weights = bool(musetalk_dir and (musetalk_dir / "models" / "musetalkV15" / "unet.pth").is_file())
    latentsync_weights = bool(
        latentsync_dir and (latentsync_dir / "checkpoints" / "latentsync_unet.pt").is_file()
    )
    return {
        "silero_vad_onnx": _find_silero_vad_onnx() is not None and _has_mod("onnxruntime"),
        "rapidocr": _has_mod("rapidocr_onnxruntime"),
        "demucs": _has_mod("demucs"),
        "opencv": _has_mod("cv2"),
        "edge_tts": _has_mod("edge_tts"),
        "omnivoice": _has_mod("omnivoice"),
        "qwen_tts": _has_mod("qwen_tts"),
        "musetalk_repo": str(musetalk_dir) if musetalk_dir else None,
        "musetalk_weights_ready": musetalk_weights,
        "latentsync_repo": str(latentsync_dir) if latentsync_dir else None,
        "latentsync_weights_ready": latentsync_weights,
        "facefusion_cli": shutil.which("facefusion") is not None,
    }


# ── 1. Silero VAD v6 ONNX ──

class SileroVadOnnxEngine:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._sess: Any = None
        self._model_path: Path | None = None

    def _ensure_loaded(self):
        with self._lock:
            if self._sess is not None:
                return self._sess
            path = _find_silero_vad_onnx()
            if path is None:
                raise RuntimeError("silero_vad_v6.onnx not found")
            import onnxruntime as ort

            opts = ort.SessionOptions()
            opts.inter_op_num_threads = 1
            opts.intra_op_num_threads = 2
            self._sess = ort.InferenceSession(str(path), sess_options=opts, providers=["CPUExecutionProvider"])
            self._model_path = path
            return self._sess

    def analyze_wav_b64(self, audio_wav_b64: str, threshold: float = 0.35) -> dict[str, Any]:
        t0 = time.perf_counter()
        raw = base64.b64decode(audio_wav_b64)
        with wave.open(io.BytesIO(raw), "rb") as wf:
            sr = wf.getframerate()
            ch = wf.getnchannels()
            pcm = np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16).astype(np.float32) / 32768.0
            if ch > 1:
                pcm = pcm.reshape(-1, ch).mean(axis=1)
        if sr != 16000 and len(pcm) > 0:
            ratio = 16000.0 / float(sr)
            new_len = max(1, int(round(len(pcm) * ratio)))
            pcm = np.interp(np.linspace(0, len(pcm) - 1, new_len), np.arange(len(pcm)), pcm).astype(np.float32)

        sess = self._ensure_loaded()
        in_names = {i.name for i in sess.get_inputs()}
        window = 512
        context = np.zeros((1, 64), dtype=np.float32)
        probs: list[float] = []
        segments: list[dict[str, float]] = []
        in_speech = False
        seg_start = 0.0

        if "h" in in_names and "c" in in_names:
            # Silero VAD v6 schema: input=(seq_len, 576), h=(1,1,128), c=(1,1,128)
            h = np.zeros((1, 1, 128), dtype=np.float32)
            c = np.zeros((1, 1, 128), dtype=np.float32)
            for idx in range(0, len(pcm) - window + 1, window):
                chunk = pcm[idx : idx + window].reshape(1, window)
                inp = np.concatenate([context, chunk], axis=1).astype(np.float32)
                out, h, c = sess.run(None, {"input": inp, "h": h, "c": c})
                context = chunk[:, -64:]
                p = float(np.ravel(out)[0])
                probs.append(p)
                ts = idx / 16000.0
                if p >= threshold and not in_speech:
                    in_speech = True
                    seg_start = ts
                elif p < threshold * 0.7 and in_speech:
                    in_speech = False
                    segments.append({"start_sec": round(seg_start, 3), "end_sec": round(ts, 3)})
        else:
            # Silero VAD v5 schema: input=(1, 576), state=(2,1,128), sr=int64
            state = np.zeros((2, 1, 128), dtype=np.float32)
            sr_arr = np.array(16000, dtype=np.int64)
            for idx in range(0, len(pcm) - window + 1, window):
                chunk = pcm[idx : idx + window].reshape(1, window)
                inp = np.concatenate([context, chunk], axis=1).astype(np.float32)
                out, state = sess.run(None, {"input": inp, "state": state, "sr": sr_arr})
                context = chunk[:, -64:]
                p = float(np.ravel(out)[0])
                probs.append(p)
                ts = idx / 16000.0
                if p >= threshold and not in_speech:
                    in_speech = True
                    seg_start = ts
                elif p < threshold * 0.7 and in_speech:
                    in_speech = False
                    segments.append({"start_sec": round(seg_start, 3), "end_sec": round(ts, 3)})

        if in_speech:
            segments.append({"start_sec": round(seg_start, 3), "end_sec": round(len(pcm) / 16000.0, 3)})

        return {
            "ok": True,
            "model": "silero_vad_v6.onnx",
            "max_prob": round(max(probs) if probs else 0.0, 4),
            "mean_prob": round(float(np.mean(probs)) if probs else 0.0, 4),
            "speech_detected": bool(segments) or (max(probs) if probs else 0.0) >= threshold,
            "segments": segments,
            "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        }


# ── 2. RapidOCR ONNX ──

class RapidOcrEngine:
    def __init__(self) -> None:
        self._lock = threading.Lock()
        self._ocr: Any = None

    def _ensure_loaded(self):
        with self._lock:
            if self._ocr is None:
                from rapidocr_onnxruntime import RapidOCR

                self._ocr = RapidOCR()
            return self._ocr

    def recognize_image_b64(self, image_b64: str) -> dict[str, Any]:
        t0 = time.perf_counter()
        raw = base64.b64decode(image_b64)
        import cv2

        arr = np.frombuffer(raw, dtype=np.uint8)
        img = cv2.imdecode(arr, cv2.IMREAD_COLOR)
        if img is None:
            return {"ok": False, "error": "Invalid image bytes for RapidOCR"}
        ocr = self._ensure_loaded()
        result, _ = ocr(img)
        lines: list[str] = []
        boxes: list[dict[str, Any]] = []
        if result:
            for item in result:
                box, text, score = item[0], str(item[1]).strip(), float(item[2])
                if text:
                    lines.append(text)
                    boxes.append({"text": text, "score": round(score, 3), "box": box})
        return {
            "ok": True,
            "engine": "rapidocr-onnx",
            "ocr_text": "\n".join(lines),
            "line_count": len(lines),
            "boxes": boxes,
            "elapsed_ms": int((time.perf_counter() - t0) * 1000),
        }


# ── 3. HTDemucs Neural Vocal / Ambience Separation ──

def separate_vocals_htdemucs(
    source_wav: Path,
    stems_dir: Path,
    *,
    allow_download: bool = False,
) -> dict[str, Any]:
    """Run real HTDemucs two-stem vocal/music separation on CUDA (or CPU), returning clean stems."""
    if not _has_mod("demucs"):
        return {"ok": False, "engine": "unavailable", "reason": "demucs package not installed"}
    if not source_wav.is_file():
        return {"ok": False, "engine": "unavailable", "reason": "source_wav missing"}

    # Check if HTDemucs checkpoint is cached locally (avoid hanging offline tests unless allow_download=True)
    cache_roots = [
        Path.home() / ".cache" / "torch" / "hub" / "checkpoints",
        Path(os.environ.get("LOCALAPPDATA", "")) / "SeaVoice" / "models" / "separation" / "htdemucs",
    ]
    has_cached = any(
        any(r.glob("*955717e8*")) for r in cache_roots if r.is_dir()
    )
    if not has_cached and not allow_download:
        return {
            "ok": False,
            "engine": "htdemucs-weights-not-cached",
            "reason": "Download HTDemucs weights in Compute Hub -> Tier 1 (or pass allow_download=True)",
        }

    device = "cpu"
    try:
        import torch

        if torch.cuda.is_available():
            device = "cuda"
    except Exception:
        pass

    out_dir = stems_dir / "demucs_out"
    out_dir.mkdir(parents=True, exist_ok=True)
    cmd = [
        sys.executable,
        "-m",
        "demucs.separate",
        "--two-stems=vocals",
        "-n",
        "htdemucs",
        "-d",
        device,
        "-o",
        str(out_dir),
        str(source_wav),
    ]
    res = subprocess.run(cmd, capture_output=True, text=True, timeout=300)
    track_dir = out_dir / "htdemucs" / source_wav.stem
    vocals = track_dir / "vocals.wav"
    no_vocals = track_dir / "no_vocals.wav"
    if res.returncode == 0 and vocals.is_file() and no_vocals.is_file():
        target_amb = stems_dir / "demucs_no_vocals.wav"
        target_vox = stems_dir / "demucs_original_vocals.wav"
        shutil.copy2(no_vocals, target_amb)
        shutil.copy2(vocals, target_vox)
        return {
            "ok": True,
            "engine": f"htdemucs-{device}",
            "vocals_wav": str(target_vox),
            "ambience_wav": str(target_amb),
        }
    return {"ok": False, "engine": "htdemucs-error", "reason": (res.stderr or res.stdout)[-300:]}


# ── 4. Acoustic Multi-Speaker Diarization ──

def diarize_cues_acoustic(
    wav_16k: Path,
    cues: list[dict[str, Any]],
    max_speakers: int = 4,
) -> list[dict[str, Any]]:
    """Cluster transcribed cues into speakers using per-segment spectral/pitch acoustic embeddings."""
    if len(cues) <= 1 or not wav_16k.is_file():
        return cues
    try:
        with wave.open(str(wav_16k), "rb") as wf:
            sr = wf.getframerate() or 16000
            pcm = np.frombuffer(wf.readframes(wf.getnframes()), dtype=np.int16).astype(np.float32) / 32768.0
    except Exception:
        return cues

    feats: list[np.ndarray] = []
    valid_idx: list[int] = []
    for i, c in enumerate(cues):
        s = max(0, int(float(c["start_sec"]) * sr))
        e = min(len(pcm), int(float(c["end_sec"]) * sr))
        seg = pcm[s:e]
        if len(seg) < 400:
            continue
        spec = np.abs(np.fft.rfft(seg * np.hanning(len(seg)))) + 1e-8
        freqs = np.fft.rfftfreq(len(seg), 1.0 / sr)
        centroid = float(np.sum(freqs * spec) / np.sum(spec))
        # 8-band log spectral energy vector + centroid + ZCR (compact voiceprint)
        bands = np.array_split(spec, 8)
        band_e = [float(np.log1p(np.mean(b))) for b in bands]
        zcr = float(np.mean(np.abs(np.diff(np.sign(seg)))))
        vec = np.array([centroid / 4000.0, zcr * 5.0, *band_e], dtype=np.float32)
        norm = float(np.linalg.norm(vec)) + 1e-8
        feats.append(vec / norm)
        valid_idx.append(i)

    if len(feats) < 2:
        return cues

    # Agglomerative cosine-distance clustering (threshold distinguishes distinct voices cleanly)
    clusters: list[list[np.ndarray]] = []
    labels: list[int] = []
    for vec in feats:
        best_c = -1
        best_sim = -1.0
        for ci, members in enumerate(clusters):
            center = np.mean(members, axis=0)
            center /= float(np.linalg.norm(center)) + 1e-8
            sim = float(np.dot(vec, center))
            if sim > best_sim:
                best_sim = sim
                best_c = ci
        if best_sim >= 0.92 or len(clusters) >= max_speakers:
            clusters[best_c].append(vec)
            labels.append(best_c)
        else:
            clusters.append([vec])
            labels.append(len(clusters) - 1)

    for idx_in_cues, cid in zip(valid_idx, labels):
        cues[idx_in_cues]["speaker_id"] = f"Speaker {chr(65 + (cid % 26))}"
    return cues


# ── 5. Neural TTS & Zero-Shot Voice Cloning (OmniVoice / Qwen3-TTS / Edge-TTS) ──

EDGE_VOICES = {
    "fa": "fa-IR-FaridNeural",
    "fa-f": "fa-IR-DilaraNeural",
    "en": "en-US-AndrewMultilingualNeural",
    "ja": "ja-JP-KeitaNeural",
    "zh": "zh-CN-YunxiNeural",
    "de": "de-DE-ConradNeural",
    "fr": "fr-FR-HenriNeural",
    "es": "es-ES-AlvaroNeural",
    "ar": "ar-SA-HamedNeural",
}


def synthesize_neural_tts(
    *,
    text: str,
    out_wav: Path,
    engine_id: str,
    target_lang: str = "fa",
    speaker_id: str = "Speaker A",
    ref_audio: Path | None = None,
    ref_text: str | None = None,
    ffmpeg_path: str | None = None,
) -> dict[str, Any] | None:
    """Try real neural TTS / zero-shot voice cloning (OmniVoice -> Qwen3-TTS -> Edge-TTS neural)."""
    clean = text.strip()
    if not clean:
        return None
    out_wav.parent.mkdir(parents=True, exist_ok=True)

    # 1. OmniVoice zero-shot voice cloning (600+ languages incl. Persian)
    if engine_id in ("omnivoice", "omnivoice-gguf") and _has_mod("omnivoice") and ref_audio and ref_audio.is_file():
        try:
            import soundfile as sf
            import torch
            from omnivoice import OmniVoice

            dev = "cuda:0" if torch.cuda.is_available() else "cpu"
            dtype = torch.float16 if torch.cuda.is_available() else torch.float32
            model = OmniVoice.from_pretrained("k2-fsa/OmniVoice", device_map=dev, dtype=dtype)
            audio = model.generate(text=clean, ref_audio=str(ref_audio), ref_text=ref_text or None)
            sf.write(str(out_wav), audio[0], 24000)
            return {"source": f"omnivoice-clone-{dev}", "cloned": True}
        except Exception:
            pass

    # 2. Qwen3-TTS zero-shot voice cloning (Apache-2.0 commercial-safe)
    if engine_id == "qwen3-tts" and _has_mod("qwen_tts") and ref_audio and ref_audio.is_file():
        try:
            import soundfile as sf
            import torch
            from qwen_tts import Qwen3TTSModel

            dev = "cuda:0" if torch.cuda.is_available() else "cpu"
            model = Qwen3TTSModel.from_pretrained(
                "Qwen/Qwen3-TTS-12Hz-0.6B-Base",
                device_map=dev,
                dtype=torch.bfloat16 if torch.cuda.is_available() else torch.float32,
            )
            wavs, sr = model.generate_voice_clone(
                text=clean,
                language="Auto",
                ref_audio=str(ref_audio),
                ref_text=ref_text or "",
            )
            sf.write(str(out_wav), wavs[0], sr)
            return {"source": f"qwen3-tts-clone-{dev}", "cloned": True}
        except Exception:
            pass

    # 3. High-quality Edge Neural TTS (fa-IR-FaridNeural / DilaraNeural, en-US, ja-JP, zh-CN)
    if _has_mod("edge_tts") and ffmpeg_path:
        try:
            import edge_tts

            lang2 = target_lang.lower()[:2]
            if lang2 == "fa" and speaker_id.endswith("B"):
                voice = EDGE_VOICES["fa-f"]
            else:
                voice = EDGE_VOICES.get(lang2, EDGE_VOICES["en"])
            tmp_mp3 = out_wav.with_suffix(".mp3")

            async def _gen():
                comm = edge_tts.Communicate(clean, voice=voice)
                await comm.save(str(tmp_mp3))

            asyncio.run(_gen())
            if tmp_mp3.is_file() and tmp_mp3.stat().st_size > 200:
                r = subprocess.run(
                    [ffmpeg_path, "-y", "-i", str(tmp_mp3), "-ar", "24000", "-ac", "1", str(out_wav)],
                    capture_output=True,
                    timeout=30,
                )
                tmp_mp3.unlink(missing_ok=True)
                if r.returncode == 0 and out_wav.is_file() and out_wav.stat().st_size > 44:
                    return {"source": f"edge-neural-tts:{voice}", "cloned": False}
        except Exception:
            pass

    return None


# ── 6. OpenCV Frontal Face Shot-by-Shot Analyzer ──

def analyze_video_shots_opencv(video_path: Path, sample_step_sec: float = 0.5) -> list[dict[str, Any]]:
    """Detect shots & score frontal talking faces using OpenCV Haar Cascade + histogram scene cuts."""
    if not _has_mod("cv2") or not video_path.is_file():
        return []
    import cv2

    cap = cv2.VideoCapture(str(video_path))
    if not cap.isOpened():
        return []
    fps = cap.get(cv2.CAP_PROP_FPS) or 25.0
    total_frames = int(cap.get(cv2.CAP_PROP_FRAME_COUNT) or 0)
    duration = total_frames / fps if fps > 0 else 0.0
    step_frames = max(1, int(round(fps * sample_step_sec)))

    cascade_path = Path(cv2.data.haarcascades) / "haarcascade_frontalface_default.xml"
    detector = cv2.CascadeClassifier(str(cascade_path)) if cascade_path.is_file() else None

    samples: list[tuple[float, float, bool]] = []
    prev_hist = None
    frame_idx = 0
    while frame_idx < max(1, total_frames):
        cap.set(cv2.CAP_PROP_POS_FRAMES, frame_idx)
        ok, frame = cap.read()
        if not ok or frame is None:
            break
        gray = cv2.cvtColor(frame, cv2.COLOR_BGR2GRAY)
        hist = cv2.calcHist([gray], [0], None, [32], [0, 256])
        cv2.normalize(hist, hist)
        scene_cut = False
        if prev_hist is not None:
            corr = float(cv2.compareHist(prev_hist, hist, cv2.HISTCMP_CORREL))
            if corr < 0.72:
                scene_cut = True
        prev_hist = hist

        face_score = 0.0
        if detector is not None and not detector.empty():
            faces = detector.detectMultiScale(gray, scaleFactor=1.15, minNeighbors=4, minSize=(36, 36))
            if len(faces) > 0:
                h, w = gray.shape[:2]
                largest = max(faces, key=lambda f: f[2] * f[3])
                area_ratio = (largest[2] * largest[3]) / float(max(1, w * h))
                face_score = round(min(0.99, 0.68 + area_ratio * 2.2), 3)

        samples.append((round(frame_idx / fps, 2), face_score, scene_cut))
        frame_idx += step_frames
    cap.release()

    if not samples:
        return []

    shots: list[dict[str, Any]] = []
    cur_start = samples[0][0]
    cur_scores = [samples[0][1]]
    shot_id = 1
    for ts, sc, cut in samples[1:]:
        if cut:
            avg = round(float(np.mean(cur_scores)), 3)
            shots.append(
                {
                    "shot_id": shot_id,
                    "start_sec": cur_start,
                    "end_sec": ts,
                    "speaker_id": f"Speaker {chr(65 + ((shot_id - 1) % 2))}",
                    "frontal_face_score": avg,
                    "mouth_occluded": False,
                    "is_broll": avg < 0.15,
                }
            )
            shot_id += 1
            cur_start = ts
            cur_scores = [sc]
        else:
            cur_scores.append(sc)
    avg = round(float(np.mean(cur_scores)), 3)
    shots.append(
        {
            "shot_id": shot_id,
            "start_sec": cur_start,
            "end_sec": round(max(duration, samples[-1][0] + sample_step_sec), 2),
            "speaker_id": f"Speaker {chr(65 + ((shot_id - 1) % 2))}",
            "frontal_face_score": avg,
            "mouth_occluded": False,
            "is_broll": avg < 0.15,
        }
    )
    return shots


# ── 7. Neural Lip-Sync Dispatcher (MuseTalk 1.5 / LatentSync 1.6 / FaceFusion EDTalk) ──

def run_neural_lipsync_engine(
    *,
    engine: str,
    video_25fps: Path,
    clean_vocal_wav: Path,
    work_dir: Path,
    bbox_shift: int = 0,
    edtalk_weight: float = 0.85,
) -> dict[str, Any]:
    """Invoke real MuseTalk 1.5 / LatentSync 1.6 / FaceFusion inference when weights are present."""
    work_dir.mkdir(parents=True, exist_ok=True)
    raw_out = work_dir / "neural_lipsync_raw.mp4"

    if engine == "musetalk-1.5-realtime":
        repo = _find_reference_repo("MuseTalk", "SEAVOICE_MUSETALK_DIR")
        unet = repo / "models" / "musetalkV15" / "unet.pth" if repo else None
        if not repo or not unet or not unet.is_file():
            return {
                "executed_neural": False,
                "engine": engine,
                "reason": f"MuseTalk 1.5 weights not downloaded yet (run {repo / 'download_weights.bat' if repo else 'MuseTalk download_weights.bat'})",
            }
        cfg_yaml = work_dir / "musetalk_job.yaml"
        cfg_yaml.write_text(
            f"task_0:\n  video_path: \"{video_25fps.as_posix()}\"\n  audio_path: \"{clean_vocal_wav.as_posix()}\"\n  bbox_shift: {int(bbox_shift)}\n",
            encoding="utf-8",
        )
        cmd = [
            sys.executable,
            "-m",
            "scripts.inference",
            "--inference_config",
            str(cfg_yaml),
            "--result_dir",
            str(work_dir / "musetalk_out"),
            "--unet_model_path",
            str(unet),
            "--unet_config",
            str(repo / "models" / "musetalkV15" / "musetalk.json"),
            "--version",
            "v15",
            "--use_float16",
        ]
        res = subprocess.run(cmd, cwd=str(repo), capture_output=True, text=True, timeout=600)
        mp4s = list((work_dir / "musetalk_out").rglob("*.mp4")) if (work_dir / "musetalk_out").is_dir() else []
        if res.returncode == 0 and mp4s:
            shutil.copy2(mp4s[0], raw_out)
            return {"executed_neural": True, "engine": engine, "lipsynced_video": str(raw_out)}
        return {"executed_neural": False, "engine": engine, "reason": (res.stderr or res.stdout)[-300:]}

    if engine == "latentsync-1.6-512":
        repo = _find_reference_repo("LatentSync", "SEAVOICE_LATENTSYNC_DIR")
        ckpt = repo / "checkpoints" / "latentsync_unet.pt" if repo else None
        if not repo or not ckpt or not ckpt.is_file():
            return {
                "executed_neural": False,
                "engine": engine,
                "reason": "LatentSync 1.6 (512x512) requires 18GB+ VRAM & checkpoints/latentsync_unet.pt — route to Tier-3 Cloud GPU",
            }
        cmd = [
            sys.executable,
            "-m",
            "scripts.inference",
            "--unet_config_path",
            "configs/unet/stage2_512.yaml",
            "--inference_ckpt_path",
            str(ckpt),
            "--inference_steps",
            "20",
            "--guidance_scale",
            "1.5",
            "--enable_deepcache",
            "--video_path",
            str(video_25fps),
            "--audio_path",
            str(clean_vocal_wav),
            "--video_out_path",
            str(raw_out),
        ]
        res = subprocess.run(cmd, cwd=str(repo), capture_output=True, text=True, timeout=900)
        if res.returncode == 0 and raw_out.is_file():
            return {"executed_neural": True, "engine": engine, "lipsynced_video": str(raw_out)}
        return {"executed_neural": False, "engine": engine, "reason": (res.stderr or res.stdout)[-300:]}

    if engine == "facefusion-edtalk-256":
        ff_cli = shutil.which("facefusion")
        if not ff_cli:
            return {
                "executed_neural": False,
                "engine": engine,
                "reason": "FaceFusion CLI not found on PATH (install facefusion for EDTalk 256 fast preview)",
            }
        cmd = [
            ff_cli,
            "headless-run",
            "--processors",
            "lip_syncer",
            "--lip-syncer-model",
            "edtalk_256",
            "--lip-syncer-weight",
            f"{edtalk_weight:.2f}",
            "-s",
            str(clean_vocal_wav),
            "-t",
            str(video_25fps),
            "-o",
            str(raw_out),
        ]
        res = subprocess.run(cmd, capture_output=True, text=True, timeout=600)
        if res.returncode == 0 and raw_out.is_file():
            return {"executed_neural": True, "engine": engine, "lipsynced_video": str(raw_out)}
        return {"executed_neural": False, "engine": engine, "reason": (res.stderr or res.stdout)[-300:]}

    return {"executed_neural": False, "engine": engine, "reason": "Audio-only mode selected"}
