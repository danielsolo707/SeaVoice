import { createSignal, onCleanup, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon } from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

export function OcrWorkspace(props: Props) {
  const [engine, setEngine] = createSignal<"windows-ocr" | "rapidocr" | "vlm">("windows-ocr")
  const [multimodalContext, setMultimodalContext] = createSignal(true)
  const [intervalMs, setIntervalMs] = createSignal(450)
  const [rx, setRx] = createSignal(120)
  const [ry, setRy] = createSignal(120)
  const [rw, setRw] = createSignal(720)
  const [rh, setRh] = createSignal(260)
  const [busy, setBusy] = createSignal(false)
  const [ocrText, setOcrText] = createSignal("")
  const [ocrTranslation, setOcrTranslation] = createSignal("")
  const [elapsedMs, setElapsedMs] = createSignal<number | null>(null)
  const [loopRunning, setLoopRunning] = createSignal(false)
  const [loopFrames, setLoopFrames] = createSignal(0)
  const [loopHits, setLoopHits] = createSignal(0)

  onMount(() => {
    const poll = async () => {
      const st = await daemon.ocrLoopStatus()
      if (st) {
        setLoopRunning(st.running)
        setLoopFrames(st.frames_checked)
        setLoopHits(st.hits_emitted)
      }
    }
    void poll()
    const id = setInterval(poll, 1500)
    onCleanup(() => clearInterval(id))
  })

  const toggleLiveLoop = async () => {
    if (loopRunning()) {
      await daemon.ocrLoopStop()
      setLoopRunning(false)
      props.onToast("Continuous screen OCR watcher stopped")
    } else {
      const r = await daemon.ocrLoopStart({
        x: rx(),
        y: ry(),
        width: rw(),
        height: rh(),
        interval_ms: intervalMs(),
        source_lang: "auto",
        target_lang: "fa",
        translate: true,
        publish_overlay: true,
      })
      if (r.ok && r.data?.running) {
        setLoopRunning(true)
        props.onToast(`Live diff-throttled OCR watching (${intervalMs()}ms) → pushing to Glass Overlay & OBS!`)
      } else {
        props.onToast("Start SeaVoice daemon to run live continuous Screen OCR")
      }
    }
  }

  const pickRegionOnScreen = async () => {
    setBusy(true)
    try {
      props.onToast("Drag a rectangle anywhere on screen (Esc to cancel)...")
      const res = await daemon.ocrPickRegion()
      if (res.ok && res.data?.picked && res.data.width && res.data.height) {
        setRx(res.data.x ?? 0)
        setRy(res.data.y ?? 0)
        setRw(res.data.width)
        setRh(res.data.height)
        props.onToast(`Picked screen region: ${res.data.width}×${res.data.height} at (${res.data.x}, ${res.data.y})`)
      } else if (res.ok) {
        props.onToast("Region selection cancelled")
      } else {
        props.onToast(res.data?.error ?? "Start SeaVoice daemon to pick screen region")
      }
    } finally {
      setBusy(false)
    }
  }

  const captureNow = async () => {
    setBusy(true)
    try {
      const res = await daemon.ocrRegion({
        x: rx(),
        y: ry(),
        width: rw(),
        height: rh(),
        engine: engine(),
        multimodal_context: multimodalContext(),
        translate: true,
        force: true,
      })
      if (res.ok && res.data?.ok) {
        setOcrText(res.data.ocr_text ?? "")
        setOcrTranslation(res.data.translation ?? "")
        setElapsedMs(res.data.elapsed_ms ?? null)
        props.onToast(
          res.data.ocr_text
            ? `Windows OCR captured ${res.data.ocr_text.length} chars in ${res.data.elapsed_ms ?? 0}ms`
            : "Region captured — no readable text detected in rectangle",
        )
      } else {
        props.onToast(res.data?.error ?? "Start SeaVoice daemon to capture Win32 screen OCR")
      }
    } finally {
      setBusy(false)
    }
  }

  return (
    <div class="sv-main">
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("ocr_title")}</h2>
            <p class="sv-muted">{props.t("ocr_desc")}</p>
          </div>
          <div class="sv-row">
            <Show when={loopRunning()}>
              <span class={`${glassClass("green", { still: true })} sv-badge`}>
                Live · {loopFrames()} frames · {loopHits()} hits
              </span>
            </Show>
            <button
              type="button"
              class={`${glassClass(loopRunning() ? "coral" : "blue", { button: true, ripple: true })} g-btn`}
              onClick={toggleLiveLoop}
            >
              {loopRunning() ? props.t("ocr_stop_loop") : props.t("ocr_start_loop")}
            </button>
            <button
              type="button"
              disabled={busy()}
              class={`${glassClass("amber", { button: true, ripple: true })} g-btn`}
              onClick={pickRegionOnScreen}
            >
              {props.t("ocr_drag_pick")}
            </button>
            <button
              type="button"
              disabled={busy()}
              class={`${glassClass("mint", { button: true, ripple: true })} g-btn`}
              onClick={captureNow}
            >
              {busy() ? "..." : props.t("ocr_capture_once")}
            </button>
          </div>
        </div>

        <div class="sv-row">
          <div class="sv-field">
            <label for="ocr-engine">{props.t("ocr_engine_label")}</label>
            <select
              id="ocr-engine"
              class="sv-select"
              value={engine()}
              onChange={(e) => setEngine(e.currentTarget.value as "windows-ocr" | "rapidocr" | "vlm")}
            >
              <option value="windows-ocr">Windows Native OCR (Zero VRAM · Sub-20ms)</option>
              <option value="rapidocr">RapidOCR ONNX (Stylized Game & Manga Fonts)</option>
              <option value="vlm">Vision LLM (OpenCode Cloud / Local VLM)</option>
            </select>
          </div>
          <div class="sv-field">
            <label for="ocr-poll">{props.t("ocr_interval_label")} ({intervalMs()} ms)</label>
            <input
              id="ocr-poll"
              type="range"
              min={150}
              max={1500}
              step={50}
              value={intervalMs()}
              onInput={(e) => setIntervalMs(Number(e.currentTarget.value))}
            />
          </div>
          <button
            type="button"
            class={`${glassClass(multimodalContext() ? "blue" : "gray", { button: true, ripple: true })} g-btn`}
            aria-pressed={multimodalContext()}
            onClick={() => setMultimodalContext(!multimodalContext())}
          >
            Multimodal Visual Context: {multimodalContext() ? "ON" : "OFF"}
          </button>
        </div>

        <div class="sv-row">
          <div class="sv-field">
            <label for="ocr-x">X (px)</label>
            <input id="ocr-x" type="number" class="sv-input sv-mono" value={rx()} onInput={(e) => setRx(Number(e.currentTarget.value) || 0)} />
          </div>
          <div class="sv-field">
            <label for="ocr-y">Y (px)</label>
            <input id="ocr-y" type="number" class="sv-input sv-mono" value={ry()} onInput={(e) => setRy(Number(e.currentTarget.value) || 0)} />
          </div>
          <div class="sv-field">
            <label for="ocr-w">Width (px)</label>
            <input id="ocr-w" type="number" class="sv-input sv-mono" value={rw()} onInput={(e) => setRw(Number(e.currentTarget.value) || 320)} />
          </div>
          <div class="sv-field">
            <label for="ocr-h">Height (px)</label>
            <input id="ocr-h" type="number" class="sv-input sv-mono" value={rh()} onInput={(e) => setRh(Number(e.currentTarget.value) || 160)} />
          </div>
        </div>
      </section>

      <Show when={ocrText() || ocrTranslation()}>
        <section class={`${glassClass("white")} sv-panel sv-selectable`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">{props.t("ocr_result_title")}</h3>
            <Show when={elapsedMs() !== null}>
              <span class={`${glassClass("green", { still: true })} sv-badge`}>{elapsedMs()} ms</span>
            </Show>
          </div>
          <div class={`${glassClass("gray", { still: true })} sv-item-card sv-bidi`} dir="auto">
            {ocrText()}
          </div>
          <Show when={ocrTranslation()}>
            <div class={`${glassClass("mint-track", { still: true })} sv-item-card sv-bidi`} dir="auto" style={{ "font-weight": "700" }}>
              {ocrTranslation()}
            </div>
          </Show>
        </section>
      </Show>
    </div>
  )
}
