import { createSignal, For, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import type { LipSyncEngine } from "@seavoice/protocol"
import { daemon } from "../lib/daemon.js"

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

  const regenerateCue = (idx: number) => {
    setCues((prev) => prev.map((c) => (c.index === idx ? { ...c, takes: c.takes + 1 } : c)))
    props.onToast(`Regenerated Cue #${idx} (saved as new take, other cues untouched)`)
  }

  const dispatchDubbing = async (preview60s: boolean) => {
    const res = await daemon.workerJob({
      kind: "dub",
      model_id: ttsEngine(),
      params: {
        project_dir: "./dub_work",
        keep_music_and_ambience: keepAmbience(),
        preview_60s: preview60s,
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
      setWorkerPlanPreview(JSON.stringify(res.data.outputs, null, 2))
      props.onToast(preview60s ? "60s golden A/B plan ready from GPU Worker" : "Dubbing plan queued on GPU Worker")
    } else {
      props.onToast(res.data?.error ?? "Start `workers/gpu-worker` (port 8890) or connect Cloud GPU")
    }
  }

  const dispatchLipSync = async () => {
    const res = await daemon.workerJob({
      kind: "lipsync",
      model_id: lipsyncEngine(),
      params: {
        source_video: sourceInput() || "clip_sample.mp4",
        clean_vocal_wav: "./dub_work/stems/dubbed_vocals_clean.wav",
        ambience_wav: keepAmbience() ? "./dub_work/stems/demucs_no_vocals.wav" : null,
        output_video: "./dub_work/output/final_lipsync.mp4",
        engine: lipsyncEngine(),
        target_fps: 25,
        bbox_shift: bboxShift(),
        local_vram_gb: 8.0,
        shots: [
          { shot_id: 1, start_sec: 0.0, end_sec: 4.2, speaker_id: "Speaker A", frontal_face_score: 0.94 },
          { shot_id: 2, start_sec: 4.2, end_sec: 8.1, speaker_id: "Speaker B", frontal_face_score: 0.89 },
        ],
      },
    })
    if (res.ok && res.data?.outputs) {
      setWorkerPlanPreview(JSON.stringify(res.data.outputs, null, 2))
      props.onToast(`Stage-3 Lip-Sync routed & planned (${lipsyncEngine()})`)
    } else {
      props.onToast(res.data?.error ?? "Start `workers/gpu-worker` (port 8890) or connect Cloud GPU")
    }
  }

  return (
    <div class="sv-main">
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("dub_title")}</h2>
            <p class="sv-muted">{props.t("dub_desc")}</p>
          </div>
          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass("amber", { button: true, ripple: true })} g-btn`}
              onClick={() => dispatchDubbing(true)}
            >
              {props.t("run_60s_test")}
            </button>
            <button
              type="button"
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
        </div>
      </section>

      <div class="sv-grid-2">
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">Editable Cue Timeline & Multi-Take Regeneration</h3>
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
                        Re-take Line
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
                </article>
              )}
            </For>
          </div>
        </section>

        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">Stage 3: Visual Lip-Sync & FFmpeg Ambience Remux</h3>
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
