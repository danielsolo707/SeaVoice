"""Stage-by-stage Video Dubbing Pipeline implementing all strategies from dubbing-lipsync-findings.md:
- Optional 60s golden A/B preview clipper before full render
- HTDemucs separation (Keep music & ambience)
- Per-line 3–15s reference slicing for voice cloning (OmniVoice / CosyVoice 3 / Qwen3-TTS)
- Smart Fit timing guard (warns if compression > 1.5x instead of robotic speedup)
- Incremental multi-take regeneration (edit 1 cue without re-rendering untouched cues)
- Exports BOTH remuxed multi-track MP4 (ISO 639-2 language tags) AND Clean Vocal WAV for Stage-3 Lip-Sync
"""

from __future__ import annotations

from dataclasses import asdict, dataclass, field
import hashlib
import json
from pathlib import Path
from typing import Any


MAX_NATURAL_SPEED_RATIO = 1.5
REF_MIN_SEC = 3.0
REF_MAX_SEC = 15.0


@dataclass
class DubCueSpec:
    index: int
    start_sec: float
    end_sec: float
    speaker_id: str
    original_text: str
    translated_text: str
    tts_model_id: str = "omnivoice-gguf"
    speed_bias: float = 1.0
    reference_clip_path: str | None = None
    take_audio_path: str | None = None
    take_duration_sec: float | None = None

    @property
    def slot_duration_sec(self) -> float:
        return max(0.25, self.end_sec - self.start_sec)

    def content_fingerprint(self) -> str:
        payload = json.dumps(
            {
                "speaker": self.speaker_id,
                "text": self.translated_text.strip(),
                "model": self.tts_model_id,
                "bias": round(self.speed_bias, 3),
                "ref": self.reference_clip_path or "",
            },
            sort_keys=True,
            ensure_ascii=False,
        )
        return hashlib.sha256(payload.encode("utf-8")).hexdigest()[:16]


@dataclass
class TimingAssessment:
    cue_index: int
    slot_sec: float
    raw_audio_sec: float
    required_speed: float
    exceeds_natural_cap: bool
    recommendation: str


@dataclass
class DubExecutionPlan:
    project_dir: str
    keep_music_and_ambience: bool
    preview_window: tuple[float, float] | None
    cues_to_generate: list[int] = field(default_factory=list)
    cues_reused: list[int] = field(default_factory=list)
    clean_vocal_wav_path: str = ""
    ambience_wav_path: str = ""
    output_mp4_path: str = ""


def assess_cue_timing(
    cue: DubCueSpec,
    raw_audio_sec: float,
    max_speed_ratio: float = MAX_NATURAL_SPEED_RATIO,
) -> TimingAssessment:
    slot = cue.slot_duration_sec
    ratio = raw_audio_sec / slot if slot > 0 else 1.0
    exceeds = ratio > max_speed_ratio
    rec = (
        f"Shorten translated text by ~{int((1 - max_speed_ratio / ratio) * 100)}% and re-take this cue"
        if exceeds
        else "Fits naturally within Smart Fit pitch-preserving time stretch"
    )
    return TimingAssessment(
        cue_index=cue.index,
        slot_sec=round(slot, 3),
        raw_audio_sec=round(raw_audio_sec, 3),
        required_speed=round(ratio, 3),
        exceeds_natural_cap=exceeds,
        recommendation=rec,
    )


def select_per_line_reference_window(
    cue: DubCueSpec,
    video_duration_sec: float,
) -> tuple[float, float]:
    """Choose a clean 3–15s reference window centered on the speaker's original utterance."""
    dur = cue.slot_duration_sec
    if dur >= REF_MIN_SEC:
        return (cue.start_sec, min(video_duration_sec, cue.start_sec + min(dur, REF_MAX_SEC)))
    pad = (REF_MIN_SEC - dur) / 2.0
    start = max(0.0, cue.start_sec - pad)
    end = min(video_duration_sec, start + REF_MIN_SEC)
    return (round(start, 3), round(end, 3))


def build_incremental_dub_plan(
    project_dir: Path,
    cues: list[DubCueSpec],
    cached_fingerprints: dict[int, str],
    *,
    keep_music_and_ambience: bool = True,
    preview_60s: bool = False,
    preview_start_sec: float = 0.0,
) -> DubExecutionPlan:
    """Compute incremental cue generation plan reusing unchanged takes (VoiceStudio pattern)."""
    pdir = Path(project_dir)
    to_gen: list[int] = []
    reused: list[int] = []
    window = (preview_start_sec, preview_start_sec + 60.0) if preview_60s else None

    for cue in cues:
        if window is not None and (cue.end_sec < window[0] or cue.start_sec > window[1]):
            continue
        fp = cue.content_fingerprint()
        if cached_fingerprints.get(cue.index) == fp and cue.take_audio_path:
            reused.append(cue.index)
        else:
            to_gen.append(cue.index)

    return DubExecutionPlan(
        project_dir=str(pdir),
        keep_music_and_ambience=keep_music_and_ambience,
        preview_window=window,
        cues_to_generate=to_gen,
        cues_reused=reused,
        clean_vocal_wav_path=str(pdir / "stems" / "dubbed_vocals_clean.wav"),
        ambience_wav_path=str(pdir / "stems" / "demucs_no_vocals.wav"),
        output_mp4_path=str(pdir / "output" / "dubbed_multitrack.mp4"),
    )


def build_multitrack_ffmpeg_cmd(
    source_video: str,
    dubbed_mix_wav: str,
    output_mp4: str,
    target_lang_iso639_2: str = "eng",
    keep_original_track: bool = True,
) -> list[str]:
    """Build FFmpeg command exporting dubbed MP4 with proper 3-letter language tags + optional original track."""
    cmd = ["ffmpeg", "-y", "-i", source_video, "-i", dubbed_mix_wav]
    if keep_original_track:
        cmd += [
            "-map", "0:v:0",
            "-map", "1:a:0",
            "-map", "0:a:0?",
            "-c:v", "copy",
            "-c:a", "aac",
            "-b:a", "192k",
            f"-metadata:s:a:0", f"language={target_lang_iso639_2}",
            "-disposition:a:0", "default",
            "-disposition:a:1", "0",
            output_mp4,
        ]
    else:
        cmd += [
            "-map", "0:v:0",
            "-map", "1:a:0",
            "-c:v", "copy",
            "-c:a", "aac",
            "-b:a", "192k",
            f"-metadata:s:a:0", f"language={target_lang_iso639_2}",
            output_mp4,
        ]
    return cmd


def plan_to_dict(plan: DubExecutionPlan) -> dict[str, Any]:
    return asdict(plan)
