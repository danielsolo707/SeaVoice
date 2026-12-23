"""Real FFmpeg / FFprobe Execution Engine for SeaVoice Dubbing & Stage-3 Lip-Sync Studio.
- Probes real video/audio streams via ffprobe
- Slices 3-15s per-line speaker reference clips
- Synthesizes per-cue takes (Windows neural/SAPI TTS fallback or external cloned WAV) with Smart Fit <= 1.5x atempo
- Mixes Clean Vocal WAV (for Stage-3 Lip-Sync) + Optional Background Ambience
- Exports multi-track MP4 with ISO 639-2 language metadata tags
- Normalizes video to 25fps for MuseTalk and executes final post-lipsync FFmpeg remux
"""

from __future__ import annotations

import base64
import json
import math
import shutil
import subprocess
import sys
import wave
from pathlib import Path
from typing import Any

from seavoice_worker.dubbing_pipeline import (
    DubCueSpec,
    MAX_NATURAL_SPEED_RATIO,
    assess_cue_timing,
    build_incremental_dub_plan,
    build_multitrack_ffmpeg_cmd,
    plan_to_dict,
    select_per_line_reference_window,
)
from seavoice_worker.lipsync_pipeline import (
    LipSyncJobSpec,
    ShotSegment,
    build_final_remux_cmd,
    build_lipsync_plan,
    build_normalize_25fps_cmd,
)
from seavoice_worker.neural_engines import (
    analyze_video_shots_opencv,
    diarize_cues_acoustic,
    run_neural_lipsync_engine,
    separate_vocals_htdemucs,
    synthesize_neural_tts,
)

ISO639_2_MAP = {
    "en": "eng",
    "fa": "fas",
    "ja": "jpn",
    "zh": "zho",
    "de": "deu",
    "fr": "fra",
    "es": "spa",
    "ar": "ara",
    "ko": "kor",
    "ru": "rus",
    "tr": "tur",
}


def find_ffmpeg() -> tuple[str | None, str | None]:
    return shutil.which("ffmpeg"), shutil.which("ffprobe")


def ingest_media_source(source: str, project_dir: Path) -> dict[str, Any]:
    """Resolve either a local media file or a YouTube/HTTP media URL (via yt-dlp) into a local MP4 path."""
    src = source.strip()
    if not src:
        return {"ok": False, "error": "Empty media path or URL"}
    if not src.lower().startswith(("http://", "https://")):
        p = Path(src)
        if not p.is_file():
            return {"ok": False, "error": f"Local file not found: {src}"}
        return {"ok": True, "local_path": str(p), "downloaded": False, "probe": probe_media(p)}

    ytdlp = shutil.which("yt-dlp")
    if not ytdlp:
        return {"ok": False, "error": "yt-dlp not found on PATH for URL download"}

    src_dir = Path(project_dir) / "source"
    src_dir.mkdir(parents=True, exist_ok=True)
    out_tpl = str(src_dir / "ingested_%(id)s.%(ext)s")
    cmd = [
        ytdlp,
        "--no-playlist",
        "-f",
        "bestvideo[height<=1080][ext=mp4]+bestaudio[ext=m4a]/best[ext=mp4]/best",
        "--merge-output-format",
        "mp4",
        "-o",
        out_tpl,
        "--print",
        "after_move:filepath",
        src,
    ]
    res = subprocess.run(cmd, capture_output=True, text=True, timeout=300)
    if res.returncode != 0:
        return {"ok": False, "error": (res.stderr or res.stdout).strip()[-400:]}
    lines = [ln.strip() for ln in res.stdout.splitlines() if ln.strip()]
    local_path = Path(lines[-1]) if lines else None
    if not local_path or not local_path.is_file():
        return {"ok": False, "error": "yt-dlp completed but output file was not found"}
    return {
        "ok": True,
        "local_path": str(local_path),
        "downloaded": True,
        "probe": probe_media(local_path),
    }


def extract_and_transcribe_cues(
    source_video: str,
    project_dir: Path,
    asr_cache: Any,
    *,
    model_id: str = "whisper-large-v3-turbo",
    language: str = "auto",
    prompt: str = "",
) -> dict[str, Any]:
    """Extract 16kHz mono WAV via FFmpeg and transcribe timestamped cues using local faster-whisper CUDA."""
    ffmpeg, _ = find_ffmpeg()
    if not ffmpeg:
        return {"ok": False, "error": "ffmpeg not found on PATH"}
    ingested = ingest_media_source(source_video, project_dir)
    if not ingested.get("ok"):
        return ingested
    local_video = Path(ingested["local_path"])
    stems = Path(project_dir) / "stems"
    stems.mkdir(parents=True, exist_ok=True)
    wav_16k = stems / "asr_input_16k.wav"
    r = subprocess.run(
        [ffmpeg, "-y", "-i", str(local_video), "-vn", "-ar", "16000", "-ac", "1", str(wav_16k)],
        capture_output=True,
        text=True,
        timeout=120,
    )
    if r.returncode != 0 or not wav_16k.is_file():
        return {"ok": False, "error": f"Audio extraction failed: {r.stderr[-300:]}"}

    if "faster-whisper" not in asr_cache.available_backends():
        return {"ok": False, "error": "faster-whisper is not installed in worker environment"}

    model = asr_cache._get_faster_whisper(model_id)
    lang_arg = None if (not language or language == "auto") else language
    segments, info = model.transcribe(
        str(wav_16k),
        language=lang_arg,
        initial_prompt=prompt.strip() or None,
        vad_filter=True,
        beam_size=1,
    )
    cues: list[dict[str, Any]] = []
    for idx, seg in enumerate(segments, start=1):
        txt = seg.text.strip()
        if not txt:
            continue
        cues.append(
            {
                "index": idx,
                "start_sec": round(float(seg.start), 2),
                "end_sec": round(float(seg.end), 2),
                "speaker_id": f"Speaker {chr(65 + ((idx - 1) % 2))}",
                "original_text": txt,
                "translated_text": txt,
            }
        )
    cues = diarize_cues_acoustic(wav_16k, cues, max_speakers=4)
    return {
        "ok": True,
        "local_video": str(local_video),
        "language": getattr(info, "language", lang_arg or "auto"),
        "cues": cues,
        "probe": ingested.get("probe"),
    }


def read_wav_as_b64(path: Path) -> str | None:
    if not path.is_file():
        return None
    return base64.b64encode(path.read_bytes()).decode("ascii")


def probe_media(media_path: str | Path) -> dict[str, Any]:
    _, ffprobe = find_ffmpeg()
    p = Path(media_path)
    if not p.is_file():
        return {"ok": False, "error": f"Media file not found: {p}"}
    if not ffprobe:
        return {"ok": False, "error": "ffprobe not found on PATH"}

    cmd = [
        ffprobe,
        "-v",
        "quiet",
        "-print_format",
        "json",
        "-show_format",
        "-show_streams",
        str(p),
    ]
    res = subprocess.run(cmd, capture_output=True, text=True, timeout=20)
    if res.returncode != 0:
        return {"ok": False, "error": res.stderr.strip() or "ffprobe failed"}
    data = json.loads(res.stdout or "{}")
    fmt = data.get("format") or {}
    streams = data.get("streams") or []
    v_stream = next((s for s in streams if s.get("codec_type") == "video"), None)
    a_streams = [s for s in streams if s.get("codec_type") == "audio"]

    fps = 0.0
    if v_stream and v_stream.get("r_frame_rate"):
        num, _, den = str(v_stream["r_frame_rate"]).partition("/")
        try:
            fps = round(float(num) / float(den or 1), 3)
        except Exception:
            fps = 0.0

    return {
        "ok": True,
        "path": str(p),
        "duration_sec": round(float(fmt.get("duration") or 0.0), 3),
        "size_bytes": int(fmt.get("size") or p.stat().st_size),
        "width": int(v_stream.get("width") or 0) if v_stream else 0,
        "height": int(v_stream.get("height") or 0) if v_stream else 0,
        "fps": fps,
        "video_codec": v_stream.get("codec_name") if v_stream else None,
        "audio_stream_count": len(a_streams),
    }


def _wav_duration_sec(path: Path) -> float:
    try:
        with wave.open(str(path), "rb") as wf:
            return wf.getnframes() / float(wf.getframerate() or 16000)
    except Exception:
        return 0.0


def _synthesize_cue_take(
    cue: DubCueSpec,
    out_wav: Path,
    *,
    allow_system_tts: bool = True,
    target_lang: str = "fa",
    ref_audio: Path | None = None,
) -> dict[str, Any]:
    """Produce a WAV take for one cue: existing take -> Neural Cloning (OmniVoice/Qwen3-TTS) -> Edge Neural TTS -> Windows SAPI -> offline preview."""
    out_wav.parent.mkdir(parents=True, exist_ok=True)
    if cue.take_audio_path and Path(cue.take_audio_path).is_file():
        shutil.copy2(cue.take_audio_path, out_wav)
        return {"source": "existing_take", "duration_sec": _wav_duration_sec(out_wav)}

    if allow_system_tts and cue.translated_text.strip():
        ffmpeg, _ = find_ffmpeg()
        neural = synthesize_neural_tts(
            text=cue.translated_text,
            out_wav=out_wav,
            engine_id=cue.tts_model_id,
            target_lang=target_lang,
            speaker_id=cue.speaker_id,
            ref_audio=ref_audio or (Path(cue.reference_clip_path) if cue.reference_clip_path else None),
            ref_text=cue.original_text,
            ffmpeg_path=ffmpeg,
        )
        if neural is not None and out_wav.is_file() and out_wav.stat().st_size > 44:
            return {**neural, "duration_sec": _wav_duration_sec(out_wav)}

    if allow_system_tts and sys.platform == "win32" and cue.translated_text.strip():
        # Try fast zero-download Windows System.Speech synthesis for instant local preview takes
        safe_text = cue.translated_text.replace("'", "''").replace("\r", " ").replace("\n", " ")
        safe_path = str(out_wav).replace("'", "''")
        ps = (
            "Add-Type -AssemblyName System.Speech; "
            "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; "
            f"$s.SetOutputToWaveFile('{safe_path}'); "
            f"$s.Speak('{safe_text}'); "
            "$s.Dispose()"
        )
        try:
            r = subprocess.run(
                ["powershell", "-NoProfile", "-NonInteractive", "-Command", ps],
                capture_output=True,
                timeout=15,
            )
            if r.returncode == 0 and out_wav.is_file() and out_wav.stat().st_size > 44:
                return {"source": "windows-sapi-preview", "duration_sec": _wav_duration_sec(out_wav)}
        except Exception:
            pass

    # Deterministic pure-Python fallback WAV (16kHz mono soft chime scaled to cue slot)
    sr = 16000
    dur = max(0.35, min(cue.slot_duration_sec, 12.0))
    n = int(sr * dur)
    freq = 220.0 + (cue.index % 7) * 35.0
    samples = bytearray()
    for i in range(n):
        env = min(1.0, i / 800.0, (n - i) / 800.0)
        val = int(4200.0 * env * math.sin(2.0 * math.pi * freq * (i / sr)))
        samples.extend(int(val).to_bytes(2, "little", signed=True))
    with wave.open(str(out_wav), "wb") as wf:
        wf.setnchannels(1)
        wf.setsampwidth(2)
        wf.setframerate(sr)
        wf.writeframes(bytes(samples))
    return {"source": "synthetic-preview", "duration_sec": round(dur, 3)}


def _fit_cue_to_slot(
    ffmpeg: str,
    raw_wav: Path,
    fitted_wav: Path,
    cue: DubCueSpec,
) -> dict[str, Any]:
    raw_dur = max(0.1, _wav_duration_sec(raw_wav))
    assessment = assess_cue_timing(cue, raw_dur, MAX_NATURAL_SPEED_RATIO)
    # Clamp pitch-preserving atempo strictly to [0.85, 1.5] so voices never sound robotic
    tempo = max(0.85, min(MAX_NATURAL_SPEED_RATIO, assessment.required_speed))
    if abs(tempo - 1.0) > 0.04:
        cmd = [
            ffmpeg,
            "-y",
            "-i",
            str(raw_wav),
            "-filter:a",
            f"atempo={tempo:.3f}",
            "-ar",
            "24000",
            "-ac",
            "1",
            str(fitted_wav),
        ]
    else:
        cmd = [ffmpeg, "-y", "-i", str(raw_wav), "-ar", "24000", "-ac", "1", str(fitted_wav)]
    res = subprocess.run(cmd, capture_output=True, text=True, timeout=30)
    if res.returncode != 0:
        shutil.copy2(raw_wav, fitted_wav)
    return {
        "cue_index": cue.index,
        "slot_sec": assessment.slot_sec,
        "raw_audio_sec": assessment.raw_audio_sec,
        "applied_tempo": round(tempo, 3),
        "exceeds_natural_cap": assessment.exceeds_natural_cap,
        "recommendation": assessment.recommendation,
    }


def execute_dubbing_job(
    *,
    project_dir: Path,
    source_video: str | None,
    cues: list[DubCueSpec],
    cached_fingerprints: dict[int, str] | None = None,
    keep_music_and_ambience: bool = True,
    preview_60s: bool = False,
    target_lang: str = "fa",
    allow_system_tts: bool = True,
) -> dict[str, Any]:
    """Execute end-to-end incremental dubbing: per-line refs -> takes -> Smart Fit -> Clean Vocal WAV -> Multi-Track MP4."""
    ffmpeg, _ = find_ffmpeg()
    if not ffmpeg:
        return {"ok": False, "error": "ffmpeg not found on PATH"}

    pdir = Path(project_dir)
    takes_dir = pdir / "takes"
    refs_dir = pdir / "refs"
    stems_dir = pdir / "stems"
    out_dir = pdir / "output"
    for d in (takes_dir, refs_dir, stems_dir, out_dir):
        d.mkdir(parents=True, exist_ok=True)

    plan = build_incremental_dub_plan(
        pdir,
        cues,
        cached_fingerprints or {},
        keep_music_and_ambience=keep_music_and_ambience,
        preview_60s=preview_60s,
    )

    media_info = probe_media(source_video) if source_video and Path(source_video).is_file() else None
    total_dur = float(media_info["duration_sec"]) if (media_info and media_info.get("ok")) else max(
        (c.end_sec for c in cues), default=10.0
    )

    # Extract 24k source audio + neural HTDemucs vocal/ambience separation (with ducked fallback if weights not cached)
    source_wav = stems_dir / "source_audio.wav"
    ambience_wav = Path(plan.ambience_wav_path)
    separation_info: dict[str, Any] = {"engine": "none"}
    if source_video and Path(source_video).is_file() and media_info and media_info.get("audio_stream_count", 0) > 0:
        subprocess.run(
            [ffmpeg, "-y", "-i", source_video, "-vn", "-ar", "24000", "-ac", "1", str(source_wav)],
            capture_output=True,
            timeout=60,
        )
        if keep_music_and_ambience and source_wav.is_file():
            sep = separate_vocals_htdemucs(source_wav, stems_dir, allow_download=False)
            separation_info = sep
            if not sep.get("ok"):
                subprocess.run(
                    [
                        ffmpeg,
                        "-y",
                        "-i",
                        str(source_wav),
                        "-filter:a",
                        "volume=0.18",
                        str(ambience_wav),
                    ],
                    capture_output=True,
                    timeout=60,
                )

    timing_reports: list[dict[str, Any]] = []
    fitted_inputs: list[tuple[DubCueSpec, Path]] = []
    reference_windows: dict[int, list[float]] = {}
    new_fingerprints: dict[int, str] = {}

    for cue in cues:
        if plan.preview_window is not None:
            if cue.end_sec < plan.preview_window[0] or cue.start_sec > plan.preview_window[1]:
                continue
        ref_start, ref_end = select_per_line_reference_window(cue, max(total_dur, cue.end_sec))
        reference_windows[cue.index] = [ref_start, ref_end]

        ref_path_used: Path | None = None
        if source_wav.is_file():
            ref_path = refs_dir / f"cue_{cue.index:04d}_ref.wav"
            subprocess.run(
                [
                    ffmpeg,
                    "-y",
                    "-ss",
                    f"{ref_start:.3f}",
                    "-t",
                    f"{max(0.5, ref_end - ref_start):.3f}",
                    "-i",
                    str(source_wav),
                    str(ref_path),
                ],
                capture_output=True,
                timeout=20,
            )
            if ref_path.is_file():
                ref_path_used = ref_path

        raw_take = takes_dir / f"cue_{cue.index:04d}_raw.wav"
        fitted_take = takes_dir / f"cue_{cue.index:04d}_fitted.wav"
        fp = cue.content_fingerprint()
        new_fingerprints[cue.index] = fp

        if cue.index in plan.cues_reused and fitted_take.is_file():
            timing_reports.append(
                {
                    "cue_index": cue.index,
                    "reused": True,
                    "slot_sec": round(cue.slot_duration_sec, 3),
                    "applied_tempo": 1.0,
                    "exceeds_natural_cap": False,
                }
            )
        else:
            synth_meta = _synthesize_cue_take(
                cue,
                raw_take,
                allow_system_tts=allow_system_tts,
                target_lang=target_lang,
                ref_audio=ref_path_used,
            )
            rep = _fit_cue_to_slot(ffmpeg, raw_take, fitted_take, cue)
            rep["reused"] = False
            rep["tts_source"] = synth_meta.get("source")
            timing_reports.append(rep)

        if fitted_take.is_file():
            fitted_inputs.append((cue, fitted_take))

    # Mix all timed dubbed cues onto a clean silence canvas -> stems/dubbed_vocals_clean.wav
    clean_vocal_wav = Path(plan.clean_vocal_wav_path)
    canvas_dur = max(1.0, min(60.0, total_dur) if preview_60s else total_dur)
    if fitted_inputs:
        cmd = [ffmpeg, "-y", "-f", "lavfi", "-t", f"{canvas_dur:.3f}", "-i", "anullsrc=r=24000:cl=mono"]
        filters: list[str] = []
        mix_labels = ["[0:a]"]
        for i, (cue, fpath) in enumerate(fitted_inputs, start=1):
            cmd += ["-i", str(fpath)]
            delay_ms = max(0, int(round(cue.start_sec * 1000)))
            filters.append(f"[{i}:a]adelay={delay_ms}|{delay_ms}[d{i}]")
            mix_labels.append(f"[d{i}]")
        filters.append(
            f"{''.join(mix_labels)}amix=inputs={len(mix_labels)}:duration=first:normalize=0[vout]"
        )
        cmd += ["-filter_complex", ";".join(filters), "-map", "[vout]", "-ar", "24000", "-ac", "1", str(clean_vocal_wav)]
        res = subprocess.run(cmd, capture_output=True, text=True, timeout=60)
        if res.returncode != 0:
            return {"ok": False, "error": f"FFmpeg vocal timeline mix failed: {res.stderr[-400:]}"}

    # Mix dubbed vocals + optional ambience -> output/dubbed_mix.wav
    dubbed_mix_wav = stems_dir / "dubbed_mix.wav"
    if keep_music_and_ambience and ambience_wav.is_file() and clean_vocal_wav.is_file():
        subprocess.run(
            [
                ffmpeg,
                "-y",
                "-i",
                str(clean_vocal_wav),
                "-i",
                str(ambience_wav),
                "-filter_complex",
                "[0:a][1:a]amix=inputs=2:duration=first:normalize=0[aout]",
                "-map",
                "[aout]",
                str(dubbed_mix_wav),
            ],
            capture_output=True,
            timeout=60,
        )
    elif clean_vocal_wav.is_file():
        shutil.copy2(clean_vocal_wav, dubbed_mix_wav)

    # Export multi-track MP4 when source video exists
    output_mp4 = Path(plan.output_mp4_path)
    remuxed = False
    if source_video and Path(source_video).is_file() and dubbed_mix_wav.is_file():
        lang3 = ISO639_2_MAP.get(target_lang.lower()[:2], "und")
        remux_cmd = build_multitrack_ffmpeg_cmd(
            source_video,
            str(dubbed_mix_wav),
            str(output_mp4),
            target_lang_iso639_2=lang3,
            keep_original_track=True,
        )
        if preview_60s:
            remux_cmd = [remux_cmd[0], "-y", "-t", "60", *remux_cmd[2:]]
        r = subprocess.run(remux_cmd, capture_output=True, text=True, timeout=120)
        remuxed = r.returncode == 0 and output_mp4.is_file()

    return {
        "ok": True,
        "plan": plan_to_dict(plan),
        "separation": separation_info,
        "media_info": media_info,
        "timing_reports": timing_reports,
        "reference_windows": reference_windows,
        "fingerprints": new_fingerprints,
        "clean_vocal_wav": str(clean_vocal_wav) if clean_vocal_wav.is_file() else None,
        "ambience_wav": str(ambience_wav) if ambience_wav.is_file() else None,
        "output_mp4": str(output_mp4) if remuxed else None,
        "output_mp4_bytes": output_mp4.stat().st_size if remuxed else 0,
    }


def execute_lipsync_job(
    *,
    spec: LipSyncJobSpec,
    shots: list[ShotSegment],
    project_dir: Path,
    target_lang: str = "fa",
) -> dict[str, Any]:
    """Execute Stage-3 Lip-Sync preparation (25fps normalize) + shot routing + final clean-vocal/ambience FFmpeg remux."""
    ffmpeg, _ = find_ffmpeg()
    plan = build_lipsync_plan(spec, shots)
    if not ffmpeg:
        return {"ok": False, "error": "ffmpeg not found on PATH", "plan": plan}

    pdir = Path(project_dir)
    ls_dir = pdir / "lipsync"
    ls_dir.mkdir(parents=True, exist_ok=True)

    src = Path(spec.source_video)
    vocals = Path(spec.clean_vocal_wav)
    ambience = Path(spec.ambience_wav) if spec.ambience_wav else None
    out_mp4 = Path(spec.output_video)
    out_mp4.parent.mkdir(parents=True, exist_ok=True)

    if not src.is_file() or not vocals.is_file():
        return {
            "ok": True,
            "executed_remux": False,
            "note": "Plan ready (provide existing source_video and clean_vocal_wav to execute FFmpeg 25fps + remux)",
            "plan": plan,
        }

    # 1. Normalize video to exact target_fps (25fps for MuseTalk)
    norm_video = ls_dir / f"source_{spec.target_fps}fps.mp4"
    norm_cmd = build_normalize_25fps_cmd(str(src), str(norm_video), spec.target_fps)
    r1 = subprocess.run(norm_cmd, capture_output=True, text=True, timeout=180)
    if r1.returncode != 0 or not norm_video.is_file():
        return {"ok": False, "error": f"25fps normalize failed: {r1.stderr[-300:]}", "plan": plan}

    # 1b. Auto-detect frontal talking shots via OpenCV if caller didn't pass explicit shots
    detected_shots = analyze_video_shots_opencv(norm_video) if not shots else []
    if detected_shots:
        plan = build_lipsync_plan(spec, [ShotSegment(**s) for s in detected_shots])

    # 1c. Invoke real neural lip-sync engine (MuseTalk 1.5 / LatentSync 1.6 / FaceFusion EDTalk) when weights exist
    neural_ls = run_neural_lipsync_engine(
        engine=spec.engine,
        video_25fps=norm_video,
        clean_vocal_wav=vocals,
        work_dir=ls_dir,
        bbox_shift=spec.bbox_shift,
        edtalk_weight=spec.edtalk_weight,
    )
    video_for_remux = (
        Path(neural_ls["lipsynced_video"])
        if neural_ls.get("executed_neural") and neural_ls.get("lipsynced_video")
        else norm_video
    )

    # 2. Final post-lipsync remux: ALWAYS replace model audio with clean dubbed vocals + optional Demucs ambience
    lang3 = ISO639_2_MAP.get(target_lang.lower()[:2], "und")
    remux_cmd = build_final_remux_cmd(
        str(video_for_remux),
        str(vocals),
        str(ambience) if (ambience and ambience.is_file()) else None,
        str(out_mp4),
        target_lang_iso639_2=lang3,
    )
    r2 = subprocess.run(remux_cmd, capture_output=True, text=True, timeout=180)
    if r2.returncode != 0 or not out_mp4.is_file():
        return {"ok": False, "error": f"Final remux failed: {r2.stderr[-300:]}", "plan": plan}

    return {
        "ok": True,
        "executed_remux": True,
        "neural_lipsync": neural_ls,
        "detected_shots_count": len(detected_shots),
        "normalized_video": str(norm_video),
        "output_video": str(out_mp4),
        "output_bytes": out_mp4.stat().st_size,
        "plan": plan,
    }
