"""Stage-3 Visual Lip-Sync Pipeline implementing all findings from dubbing-lipsync-findings.md:
- Automatic 25fps conversion (MuseTalk requirement)
- VRAM & Cloud GPU routing guard (LatentSync 1.6 512x512 requires >=18GB VRAM)
- Shot-by-shot multi-speaker frontal closeup router (skips B-roll, profiles, occluded shots)
- Clean Vocal WAV input -> lip-sync video -> FFmpeg post-remux with Demucs background ambience
"""

from __future__ import annotations

from dataclasses import asdict, dataclass
from typing import Literal


LipSyncEngine = Literal[
    "facefusion-edtalk-256",
    "musetalk-1.5-realtime",
    "latentsync-1.6-512",
]


@dataclass
class ShotSegment:
    shot_id: int
    start_sec: float
    end_sec: float
    speaker_id: str
    frontal_face_score: float  # 0.0..1.0
    mouth_occluded: bool = False
    is_broll: bool = False


@dataclass
class LipSyncJobSpec:
    source_video: str
    clean_vocal_wav: str
    ambience_wav: str | None
    output_video: str
    engine: LipSyncEngine = "musetalk-1.5-realtime"
    target_fps: int = 25
    bbox_shift: int = 0
    edtalk_weight: float = 0.85
    face_restore: Literal["none", "codeformer-light", "gfpgan-light"] = "none"
    local_vram_gb: float = 8.0


ENGINE_MIN_VRAM_GB: dict[LipSyncEngine, float] = {
    "facefusion-edtalk-256": 4.0,
    "musetalk-1.5-realtime": 4.0,
    "latentsync-1.6-512": 18.0,
}


def resolve_lipsync_route(engine: LipSyncEngine, local_vram_gb: float) -> dict:
    """Decide whether the chosen lip-sync model fits local VRAM or must route to Tier 3 Cloud GPU."""
    req = ENGINE_MIN_VRAM_GB[engine]
    if local_vram_gb >= req:
        return {
            "route": "local",
            "engine": engine,
            "required_vram_gb": req,
            "reason": f"{engine} fits inside local {local_vram_gb:.1f}GB VRAM",
        }
    return {
        "route": "cloud-gpu",
        "engine": engine,
        "required_vram_gb": req,
        "reason": f"{engine} requires >= {req:.0f}GB VRAM (local has {local_vram_gb:.1f}GB) — routing to Tier 3 Cloud GPU",
    }


def filter_lipsync_shots(
    shots: list[ShotSegment],
    *,
    min_frontal_score: float = 0.65,
) -> tuple[list[ShotSegment], list[ShotSegment]]:
    """Split shots into (process_with_lipsync, passthrough_unchanged) per pro dubbing practice."""
    process: list[ShotSegment] = []
    passthrough: list[ShotSegment] = []
    for shot in shots:
        if shot.is_broll or shot.mouth_occluded or shot.frontal_face_score < min_frontal_score:
            passthrough.append(shot)
        else:
            process.append(shot)
    return process, passthrough


def build_normalize_25fps_cmd(input_video: str, output_25fps: str, target_fps: int = 25) -> list[str]:
    return [
        "ffmpeg",
        "-y",
        "-i", input_video,
        "-vf", f"fps={int(target_fps)}",
        "-c:v", "libx264",
        "-crf", "18",
        "-preset", "fast",
        "-an",
        output_25fps,
    ]


def build_final_remux_cmd(
    lipsynced_video: str,
    clean_vocal_wav: str,
    ambience_wav: str | None,
    output_mp4: str,
    target_lang_iso639_2: str = "eng",
) -> list[str]:
    """Always discard raw lip-sync model audio and remux clean dubbed vocals + Demucs ambience."""
    if ambience_wav:
        return [
            "ffmpeg",
            "-y",
            "-i", lipsynced_video,
            "-i", clean_vocal_wav,
            "-i", ambience_wav,
            "-filter_complex", "[1:a][2:a]amix=inputs=2:duration=longest:dropout_transition=0[aout]",
            "-map", "0:v:0",
            "-map", "[aout]",
            "-c:v", "copy",
            "-c:a", "aac",
            "-b:a", "192k",
            "-metadata:s:a:0", f"language={target_lang_iso639_2}",
            output_mp4,
        ]
    return [
        "ffmpeg",
        "-y",
        "-i", lipsynced_video,
        "-i", clean_vocal_wav,
        "-map", "0:v:0",
        "-map", "1:a:0",
        "-c:v", "copy",
        "-c:a", "aac",
        "-b:a", "192k",
        "-metadata:s:a:0", f"language={target_lang_iso639_2}",
        output_mp4,
    ]


def build_lipsync_plan(spec: LipSyncJobSpec, shots: list[ShotSegment]) -> dict:
    route = resolve_lipsync_route(spec.engine, spec.local_vram_gb)
    to_sync, skipped = filter_lipsync_shots(shots)
    return {
        "route": route,
        "target_fps": spec.target_fps,
        "bbox_shift": spec.bbox_shift,
        "edtalk_weight": spec.edtalk_weight,
        "face_restore": spec.face_restore,
        "shots_to_lipsync": [asdict(s) for s in to_sync],
        "shots_passthrough": [asdict(s) for s in skipped],
        "normalize_cmd": build_normalize_25fps_cmd(spec.source_video, "work_25fps.mp4", spec.target_fps),
        "remux_cmd": build_final_remux_cmd(
            "lipsynced_raw.mp4", spec.clean_vocal_wav, spec.ambience_wav, spec.output_video
        ),
    }
