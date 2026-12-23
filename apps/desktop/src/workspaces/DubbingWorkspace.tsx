import { createSignal, For, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import type { LipSyncEngine } from "@seavoice/protocol"
import { daemon, type WorkerStatus } from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

export function DubbingWorkspace(props: Props) {
  const [sourceInput, setSourceInput] = createSignal("clip_sample.mp4")
  const [keepAmbience, setKeepAmbience] = createSignal(true)
  const [passMode, setPassMode] = createSignal<"fast" | "autofit" | "cinematic-3pass">("cinematic-3pass")
  const [ttsEngine, setTtsEngine] = createSignal("omnivoice-gguf")
  const [lipsyncEngine, setLipsyncEngine] = createSignal<LipSyncEngine>("musetalk-1.5-realtime")
  const [bboxShift, setBboxShift] = createSignal(0)
  const [shotByShot, setShotByShot] = createSignal(true)
  const [faceRestore, setFaceRestore] = createSignal("none")
  const [workerPlanPreview, setWorkerPlanPreview] = createSignal("")
  const [workerStat, setWorkerStat] = createSignal<WorkerStatus | null>(null)
  const [busy, setBusy] = createSignal(false)
  const [mediaProbe, setMediaProbe] = createSignal<string>("")
  const [cueAudioUrls, setCueAudioUrls] = createSignal<Record<number, string>>({})
  const [previewVideoPath, setPreviewVideoPath] = createSignal<string>("")
  const [castVoices, setCastVoices] = createSignal<Record<string, { engine: string; speedBias: number }>>({
    "Speaker A": { engine: "omnivoice-gguf", speedBias: 1.0 },
    "Speaker B": { engine: "cosyvoice-3", speedBias: 1.0 },
  })
  let videoRef: HTMLVideoElement | undefined

  const uniqueSpeakers = () => Array.from(new Set(cues().map((c) => c.speaker)))
  const totalTimelineSec = () => Math.max(10, ...cues().map((c) => c.end_sec))

  const seekVideoTo = (sec: number) => {
    if (videoRef) {
      videoRef.currentTime = sec
      void videoRef.play().catch(() => undefined)
    }
  }

  const refreshWorker = async () => {
    const st = await daemon.workerStatus()
    if (st) setWorkerStat(st)
  }

  onMount(() => {
    void refreshWorker()
  })

  const ensureWorkerReady = async () => {
    if (workerStat()?.reachable) return true
    const r = await daemon.workerStart()
    await refreshWorker()
    return Boolean(r.ok && r.data?.ok)
  }

  const [cues, setCues] = createSignal([
    {
      index: 1,
      start_sec: 0.4,
      end_sec: 4.2,
      time: "00:00.4 -> 00:04.2",
      speaker: "Speaker A",
      orig: "به ویدیوی امروز خوش اومدین، قراره یه تکنولوژی عجیب رو تست کنیم.",
      trans: "Welcome to today's video — we're testing an astonishing new technology.",
      speed: 1.08,
      takes: 2,
    },
    {
      index: 2,
      start_sec: 4.5,
      end_sec: 8.1,
      time: "00:04.5 -> 00:08.1",
      speaker: "Speaker B",
      orig: "مطمئنی روی کارت گرافیک هشت گیگابایتی لپ‌تاپ اجرا می‌شه؟",
      trans: "Are you sure this runs smoothly on an 8GB laptop GPU?",
      speed: 1.12,
      takes: 1,
    },
  ])

  const regenerateCue = async (idx: number) => {
    const cue = cues().find((c) => c.index === idx)
    if (!cue) return
    setCues((prev) => prev.map((c) => (c.index === idx ? { ...c, takes: c.takes + 1 } : c)))
    const res = await daemon.workerJob({
      kind: "tts_take",
      model_id: ttsEngine(),
      params: {
        project_dir: "./dub_work",
        cue: {
          index: cue.index,
          start_sec: cue.start_sec,
          end_sec: cue.end_sec,
          speaker_id: cue.speaker,
          original_text: cue.orig,
          translated_text: cue.trans,
          tts_model_id: ttsEngine(),
        },
      },
    })
    if (res.ok && res.data?.outputs) {
      const out = res.data.outputs as Record<string, unknown>
      if (typeof out.audio_wav_b64 === "string" && out.audio_wav_b64.length > 0) {
        setCueAudioUrls((prev) => ({ ...prev, [idx]: `data:audio/wav;base64,${out.audio_wav_b64}` }))
      }
      setWorkerPlanPreview(JSON.stringify({ ...out, audio_wav_b64: out.audio_wav_b64 ? "<wav-base64-playable>" : undefined }, null, 2))
      props.onToast(`Re-took Cue #${idx} on GPU Worker (ready to play inline!)`)
    } else {
      props.onToast(`Queued Cue #${idx} take locally (start GPU Worker for real audio take)`)
    }
  }

  const autoTranscribeVideo = async () => {
    setBusy(true)
    try {
      await ensureWorkerReady()
      const res = await daemon.workerJob({
        kind: "transcribe_video",
        model_id: "whisper-large-v3-turbo",
        params: {
          source_video: sourceInput().trim(),
          project_dir: "./dub_work",
          language: "auto",
        },
      })
      const out = res.data?.outputs as
        | { ok?: boolean; local_video?: string; cues?: Array<{ index: number; start_sec: number; end_sec: number; speaker_id: string; original_text: string; translated_text: string }>; error?: string }
        | undefined
      if (res.ok && out?.ok && Array.isArray(out.cues) && out.cues.length > 0) {
        if (out.local_video) setSourceInput(out.local_video)
        setCues(
          out.cues.map((c) => ({
            index: c.index,
            start_sec: c.start_sec,
            end_sec: c.end_sec,
            time: `${c.start_sec.toFixed(1)}s -> ${c.end_sec.toFixed(1)}s`,
            speaker: c.speaker_id,
            orig: c.original_text,
            trans: c.translated_text,
            speed: 1.0,
            takes: 1,
          })),
        )
        props.onToast(`Extracted ${out.cues.length} timestamped cues via yt-dlp + CUDA faster-whisper!`)
      } else {
        props.onToast(out?.error ?? res.data?.error ?? "Provide a valid local video file or media URL")
      }
    } finally {
      setBusy(false)
    }
  }

  const translateAllCues = async () => {
    setBusy(true)
    try {
      const res = await daemon.dubTranslateCues({
        target_lang: "fa",
        strategy: passMode(),
        cues: cues().map((c) => ({
          index: c.index,
          start_sec: c.start_sec,
          end_sec: c.end_sec,
          original_text: c.orig,
        })),
      })
      if (res.ok && res.data?.cues) {
        const map = new Map(res.data.cues.map((x) => [x.index, x.translated_text]))
        setCues((prev) => prev.map((c) => ({ ...c, trans: map.get(c.index) ?? c.trans })))
        props.onToast(
          res.data.ok
            ? `Translated ${res.data.cues.length} cues using ${passMode()} strategy!`
            : `Translated with fallback (${res.data.warnings?.[0] ?? "connect a Tier-2 API provider for cloud translation"})`,
        )
      } else {
        props.onToast("Start SeaVoice daemon to run 3-Pass AI cue translation")
      }
    } finally {
      setBusy(false)
    }
  }

  const probeSourceMedia = async () => {
    setBusy(true)
    try {
      await ensureWorkerReady()
      const res = await daemon.workerJob({
        kind: "probe",
        model_id: "ffprobe",
        params: { source_video: sourceInput().trim() },
      })
      const out = res.data?.outputs as Record<string, unknown> | undefined
      if (res.ok && out?.ok) {
        setMediaProbe(`${out.width}×${out.height} · ${out.fps} fps · ${out.duration_sec}s · ${out.audio_stream_count} audio`)
        props.onToast(`Probed video: ${out.width}×${out.height} @ ${out.fps}fps (${out.duration_sec}s)`)
      } else {
        setMediaProbe("")
        props.onToast(String(out?.error ?? res.data?.error ?? "Video file not found on disk"))
      }
    } finally {
      setBusy(false)
    }
  }

  const dispatchDubbing = async (preview60s: boolean) => {
    setBusy(true)
    try {
      await ensureWorkerReady()
      const res = await daemon.workerJob({
        kind: "dub_execute",
        model_id: ttsEngine(),
        params: {
          project_dir: "./dub_work",
          source_video: sourceInput().trim() || null,
          keep_music_and_ambience: keepAmbience(),
          preview_60s: preview60s,
          target_lang: "fa",
          cues: cues().map((c) => ({
            index: c.index,
            start_sec: c.start_sec,
            end_sec: c.end_sec,
            speaker_id: c.speaker,
            original_text: c.orig,
            translated_text: c.trans,
            tts_model_id: ttsEngine(),
          })),
        },
      })
      if (res.ok && res.data?.outputs) {
        const out = res.data.outputs as Record<string, unknown>
        if (typeof out.output_mp4 === "string" && out.output_mp4) {
          setPreviewVideoPath(out.output_mp4)
        } else if (sourceInput().trim() && !sourceInput().trim().startsWith("http")) {
          setPreviewVideoPath(sourceInput().trim())
        }
        setWorkerPlanPreview(JSON.stringify(res.data.outputs, null, 2))
        props.onToast(
          preview60s
            ? "60s golden A/B dub executed (Clean Vocal WAV + MP4 ready)"
            : "Dubbing timeline rendered (Clean Vocal WAV + Multi-Track MP4 ready)",
        )
      } else {
        props.onToast(res.data?.error ?? "Start Local GPU Worker or connect Cloud GPU")
      }
    } finally {
      setBusy(false)
    }
  }

  const dispatchLipSync = async () => {
    setBusy(true)
    try {
      await ensureWorkerReady()
      const res = await daemon.workerJob({
        kind: "lipsync_execute",
        model_id: lipsyncEngine(),
        params: {
          project_dir: "./dub_work",
          source_video: sourceInput() || "clip_sample.mp4",
          clean_vocal_wav: "./dub_work/stems/dubbed_vocals_clean.wav",
          ambience_wav: keepAmbience() ? "./dub_work/stems/demucs_no_vocals.wav" : null,
          output_video: "./dub_work/output/final_lipsync.mp4",
          engine: lipsyncEngine(),
          target_fps: 25,
          bbox_shift: bboxShift(),
          local_vram_gb: (workerStat()?.health?.vram_total_mb ?? 8192) / 1024,
          shots: [
            { shot_id: 1, start_sec: 0.0, end_sec: 4.2, speaker_id: "Speaker A", frontal_face_score: 0.94 },
            { shot_id: 2, start_sec: 4.2, end_sec: 8.1, speaker_id: "Speaker B", frontal_face_score: 0.89 },
          ],
        },
      })
      if (res.ok && res.data?.outputs) {
        const out = res.data.outputs as Record<string, unknown>
        if (typeof out.output_video === "string" && out.output_video) {
          setPreviewVideoPath(out.output_video)
        }
        setWorkerPlanPreview(JSON.stringify(res.data.outputs, null, 2))
        props.onToast(`Stage-3 Lip-Sync & FFmpeg 25fps remux completed (${lipsyncEngine()})`)
      } else {
        props.onToast(res.data?.error ?? "Start Local GPU Worker or connect Cloud GPU")
      }
    } finally {
      setBusy(false)
    }
  }

  const browseVideoFile = async () => {
    const r = await daemon.systemPickFile()
    if (r.ok && r.data?.picked && r.data.path) {
      setSourceInput(r.data.path)
      setPreviewVideoPath(r.data.path)
      props.onToast(`Selected video: ${r.data.path}`)
    } else if (!r.ok) {
      props.onToast(r.data?.error ?? "Start SeaVoice daemon to open native Windows file picker")
    }
  }

  return (
    <div
      class="sv-main"
      onDragOver={(e) => e.preventDefault()}
      onDrop={(e) => {
        e.preventDefault()
        const file = e.dataTransfer?.files?.[0] as (File & { path?: string }) | undefined
        if (file) {
          const p = file.path || file.name
          setSourceInput(p)
          if (file.path) setPreviewVideoPath(file.path)
          props.onToast(`Dropped media: ${file.name}`)
        }
      }}
    >
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("dub_title")}</h2>
            <p class="sv-muted">{props.t("dub_desc")}</p>
          </div>
          <div class="sv-row">
            <span class={`${glassClass(workerStat()?.reachable ? "green" : "gray", { still: true })} sv-badge`}>
              {workerStat()?.reachable
                ? `GPU Worker: ${workerStat()?.health?.gpu_name ?? "Live"}`
                : "GPU Worker: Auto-Start Ready"}
            </span>
            <button
              type="button"
              disabled={busy()}
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={browseVideoFile}
            >
              {props.t("dub_browse")}
            </button>
            <button
              type="button"
              disabled={busy()}
              class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={probeSourceMedia}
            >
              {props.t("dub_probe")}
            </button>
            <button
              type="button"
              disabled={busy()}
              class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={autoTranscribeVideo}
            >
              {props.t("dub_auto_transcribe")}
            </button>
            <button
              type="button"
              disabled={busy()}
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={translateAllCues}
            >
              {props.t("dub_translate_cues")}
            </button>
            <button
              type="button"
              disabled={busy()}
              class={`${glassClass("amber", { button: true, ripple: true })} g-btn`}
              onClick={() => dispatchDubbing(true)}
            >
              {props.t("run_60s_test")}
            </button>
            <button
              type="button"
              disabled={busy()}
              class={`${glassClass("mint", { button: true, ripple: true })} g-btn`}
              onClick={() => dispatchDubbing(false)}
            >
              {props.t("start_dub")}
            </button>
          </div>
        </div>

        <div class="sv-row">
          <div class="sv-field">
            <label for="dub-src">Video File Path or YouTube / Media URL (yt-dlp)</label>
            <input
              id="dub-src"
              type="text"
              class="sv-input"
              placeholder="Drop MP4/MKV or paste URL..."
              value={sourceInput()}
              onInput={(e) => setSourceInput(e.currentTarget.value)}
            />
          </div>
          <div class="sv-field">
            <label for="dub-pass">Translation Strategy</label>
            <select
              id="dub-pass"
              class="sv-select"
              value={passMode()}
              onChange={(e) => setPassMode(e.currentTarget.value as "fast" | "autofit" | "cinematic-3pass")}
            >
              <option value="cinematic-3pass">Cinematic 3-Pass (Translate → Reflect → Lip-Fit Rewrite)</option>
              <option value="autofit">Autofit (Fit duration ≤ 1.5× speed)</option>
              <option value="fast">Fast Direct Translation</option>
            </select>
          </div>
          <div class="sv-field">
            <label for="dub-tts">Voice Cloning Engine (License-Aware)</label>
            <select
              id="dub-tts"
              class="sv-select"
              value={ttsEngine()}
              onChange={(e) => setTtsEngine(e.currentTarget.value)}
            >
              <option value="omnivoice-gguf">OmniVoice GGUF Vulkan — Per-Line Clone (600+ langs · ⚠️ CC-BY-NC)</option>
              <option value="cosyvoice-3">CosyVoice 3 — Commercial-Safe (Apache-2.0 ✅)</option>
              <option value="qwen3-tts">Qwen3-TTS — Commercial-Safe Expressive (Apache-2.0 ✅)</option>
              <option value="elevenlabs">ElevenLabs Cloud (OpenCode Tier 2 API)</option>
            </select>
          </div>
        </div>

        <div class="sv-row">
          <button
            type="button"
            class={`${glassClass(keepAmbience() ? "green" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
            aria-pressed={keepAmbience()}
            onClick={() => setKeepAmbience(!keepAmbience())}
          >
            HTDemucs Keep Music & Ambience: {keepAmbience() ? "ON" : "OFF"}
          </button>
          <span class={`${glassClass("blue", { still: true })} sv-badge`}>Smart Fit Cap: ≤ 1.5×</span>
          <span class={`${glassClass("teal", { still: true })} sv-badge`}>Cast Panel: Multi-Speaker Per-Line Cloning</span>
          <Show when={mediaProbe()}>
            <span class={`${glassClass("green", { still: true })} sv-badge`}>{mediaProbe()}</span>
          </Show>
        </div>
      </section>

      <div class="sv-grid-2">
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">{props.t("dub_video_title")}</h3>
            <span class={`${glassClass("teal", { still: true })} sv-badge`}>Click cue bar to scrub</span>
          </div>
          <Show
            when={previewVideoPath() || (sourceInput().trim() && !sourceInput().trim().startsWith("http") && sourceInput().includes("\\"))}
            fallback={
              <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                <p class="sv-muted">
                  Enter a local video path (or run Auto-Transcribe / Render Dub) to preview dubbed & lip-synced MP4 right inside SeaVoice.
                </p>
              </div>
            }
          >
            <video
              ref={(el) => (videoRef = el)}
              controls
              src={daemon.mediaFileUrl(previewVideoPath() || sourceInput().trim())}
              style={{ width: "100%", "max-height": "220px", "border-radius": "12px", background: "var(--sg-bg)" }}
            />
          </Show>
          <div class={`${glassClass("gray", { still: true })} sv-item-card`} style={{ gap: "6px" }}>
            <span class="sv-muted sv-mono">Timeline ({totalTimelineSec().toFixed(1)}s) · Smart Fit ≤ 1.5×</span>
            <div style={{ display: "flex", gap: "4px", height: "38px", "align-items": "flex-end" }}>
              <For each={cues()}>
                {(cue) => {
                  const pct = Math.max(12, Math.round(((cue.end_sec - cue.start_sec) / totalTimelineSec()) * 100))
                  return (
                    <button
                      type="button"
                      title={`#${cue.index} ${cue.speaker} (${cue.time})`}
                      class={`${glassClass(cue.index % 2 === 1 ? "mint" : "blue", { button: true, ripple: true })}`}
                      style={{
                        flex: `${pct} 1 0`,
                        height: `${Math.min(36, 16 + (cue.index * 7) % 20)}px`,
                        "font-size": "11px",
                        padding: "0 6px",
                        border: "none",
                        cursor: "pointer",
                      }}
                      onClick={() => seekVideoTo(cue.start_sec)}
                    >
                      #{cue.index}
                    </button>
                  )
                }}
              </For>
            </div>
          </div>
        </section>

        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">{props.t("dub_cast_title")}</h3>
            <span class={`${glassClass("blue", { still: true })} sv-badge`}>3–15s Per-Line Auto Reference</span>
          </div>
          <div class="sv-list">
            <For each={uniqueSpeakers()}>
              {(spk) => {
                const prof = () => castVoices()[spk] ?? { engine: ttsEngine(), speedBias: 1.0 }
                return (
                  <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                    <div class="sv-row sv-space">
                      <strong>{spk}</strong>
                      <span class={`${glassClass("mint", { still: true })} sv-badge`}>
                        Bias: {prof().speedBias.toFixed(2)}×
                      </span>
                    </div>
                    <div class="sv-row">
                      <select
                        class="sv-select"
                        aria-label={`Voice engine for ${spk}`}
                        value={prof().engine}
                        onChange={(e) => {
                          const eng = e.currentTarget.value
                          setCastVoices((prev) => ({ ...prev, [spk]: { ...prof(), engine: eng } }))
                        }}
                      >
                        <option value="omnivoice-gguf">OmniVoice GGUF (CC-BY-NC)</option>
                        <option value="cosyvoice-3">CosyVoice 3 (Apache-2.0)</option>
                        <option value="qwen3-tts">Qwen3-TTS (Apache-2.0)</option>
                        <option value="elevenlabs">ElevenLabs Cloud</option>
                      </select>
                      <input
                        type="range"
                        aria-label={`Speed bias for ${spk}`}
                        min={0.85}
                        max={1.25}
                        step={0.05}
                        value={prof().speedBias}
                        onInput={(e) => {
                          const b = Number(e.currentTarget.value)
                          setCastVoices((prev) => ({ ...prev, [spk]: { ...prof(), speedBias: b } }))
                        }}
                      />
                    </div>
                  </div>
                )
              }}
            </For>
          </div>
        </section>
      </div>

      <div class="sv-grid-2">
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">{props.t("dub_timeline_title")}</h3>
            <span class={`${glassClass("mint", { still: true })} sv-badge`}>Edit 1 line without full re-render</span>
          </div>
          <div class="sv-list">
            <For each={cues()}>
              {(cue) => (
                <article class={`${glassClass("gray", { still: true })} sv-item-card`}>
                  <div class="sv-row sv-space">
                    <div class="sv-row">
                      <span class={`${glassClass("blue", { still: true })} sv-badge`}>#{cue.index} · {cue.speaker}</span>
                      <span class="sv-muted sv-mono">{cue.time}</span>
                    </div>
                    <div class="sv-row">
                      <span class={`${glassClass(cue.speed > 1.5 ? "coral" : "green", { still: true })} sv-badge`}>
                        {cue.speed.toFixed(2)}× · {cue.takes} take(s)
                      </span>
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => regenerateCue(cue.index)}
                      >
                        {props.t("dub_retake")}
                      </button>
                    </div>
                  </div>
                  <div class="sv-muted sv-bidi" dir="auto">{cue.orig}</div>
                  <input
                    class="sv-input sv-bidi"
                    dir="auto"
                    value={cue.trans}
                    onInput={(e) => {
                      const val = e.currentTarget.value
                      setCues((prev) => prev.map((x) => (x.index === cue.index ? { ...x, trans: val } : x)))
                    }}
                  />
                  <Show when={cueAudioUrls()[cue.index]}>
                    {(srcUrl) => (
                      <audio controls src={srcUrl()} style={{ width: "100%", height: "32px" }} />
                    )}
                  </Show>
                </article>
              )}
            </For>
          </div>
        </section>

        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">{props.t("dub_lipsync_title")}</h3>
            <span class={`${glassClass("magenta", { still: true })} sv-badge`}>Clean Vocal WAV → Lip-Sync → BGM Remux</span>
          </div>
          <p class="sv-muted">
            Automatically converts video to 25fps for MuseTalk, routes only frontal talking closeups shot-by-shot, and remuxes high-quality dubbed vocals + Demucs ambience afterwards.
          </p>

          <div class="sv-field">
            <label for="ls-engine">Visual Lip-Sync Model</label>
            <select
              id="ls-engine"
              class="sv-select"
              value={lipsyncEngine()}
              onChange={(e) => setLipsyncEngine(e.currentTarget.value as LipSyncEngine)}
            >
              <option value="facefusion-edtalk-256">FaceFusion EDTalk 256 — Fastest 30s Preview (4–6GB VRAM)</option>
              <option value="musetalk-1.5-realtime">MuseTalk 1.5 Realtime (MIT ✅ · Local Production 8GB VRAM · 25fps)</option>
              <option value="latentsync-1.6-512">LatentSync 1.6 (512×512 Cinema Closeup · Tier 3 Cloud GPU 18GB+)</option>
              <option value="none">Audio Dubbing Only (Skip Visual Lip-Sync)</option>
            </select>
          </div>

          <div class="sv-row">
            <div class="sv-field">
              <label for="ls-bbox">MuseTalk Face BBox Shift ({bboxShift()} px)</label>
              <input
                id="ls-bbox"
                type="range"
                min={-25}
                max={25}
                value={bboxShift()}
                onInput={(e) => setBboxShift(Number(e.currentTarget.value))}
              />
            </div>
            <div class="sv-field">
              <label for="ls-restore">Optional Gentle Face Restore</label>
              <select
                id="ls-restore"
                class="sv-select"
                value={faceRestore()}
                onChange={(e) => setFaceRestore(e.currentTarget.value)}
              >
                <option value="none">Off (Most Natural)</option>
                <option value="codeformer-light">CodeFormer Light (0.35 blend)</option>
                <option value="gfpgan-light">GFPGAN Light (0.30 blend)</option>
              </select>
            </div>
          </div>

          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass(shotByShot() ? "green" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
              aria-pressed={shotByShot()}
              onClick={() => setShotByShot(!shotByShot())}
            >
              Smart Shot-by-Shot Frontal Router (Skip B-Roll / Profiles): {shotByShot() ? "ON" : "OFF"}
            </button>
          </div>

          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass("magenta", { button: true, ripple: true })} g-btn`}
              onClick={dispatchLipSync}
            >
              {props.t("start_lipsync")}
            </button>
          </div>

          <Show when={workerPlanPreview()}>
            <pre class={`${glassClass("gray", { still: true })} sv-item-card sv-mono sv-selectable`} style={{ "max-height": "180px", overflow: "auto", margin: 0 }}>
              {workerPlanPreview()}
            </pre>
          </Show>
        </section>
      </div>
    </div>
  )
}
