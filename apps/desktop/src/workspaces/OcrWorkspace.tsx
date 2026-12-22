import { createSignal } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

export function OcrWorkspace(props: Props) {
  const [engine, setEngine] = createSignal<"windows-ocr" | "rapidocr" | "vlm">("windows-ocr")
  const [multimodalContext, setMultimodalContext] = createSignal(true)
  const [intervalMs, setIntervalMs] = createSignal(450)

  return (
    <div class="sv-main">
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("ocr_title")}</h2>
            <p class="sv-muted">{props.t("ocr_desc")}</p>
          </div>
          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass("mint", { button: true, ripple: true })} g-btn`}
              onClick={() => props.onToast("Drag a screen region (Alt+Q) to start live OCR translation")}
            >
              Select Capture Region (Alt+Q)
            </button>
          </div>
        </div>

        <div class="sv-row">
          <div class="sv-field">
            <label for="ocr-engine">OCR / Vision Engine</label>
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
            <label for="ocr-poll">Diff-Throttled Capture Interval ({intervalMs()} ms)</label>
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
            Multimodal Visual Context for Live Audio: {multimodalContext() ? "ON" : "OFF"}
          </button>
        </div>
      </section>
    </div>
  )
}
