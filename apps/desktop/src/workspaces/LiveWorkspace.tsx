import { createSignal, For } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import type { ComputeTier } from "@seavoice/protocol"

interface Props {
  t: (k: string) => string
  activeTier: ComputeTier
  onToast: (msg: string) => void
}

export function LiveWorkspace(props: Props) {
  const [listening, setListening] = createSignal(false)
  const [liveDubbing, setLiveDubbing] = createSignal(false)
  const [layoutMode, setLayoutMode] = createSignal<"wrap" | "ellipsis" | "shrink" | "rollup">("rollup")
  const [vadMode, setVadMode] = createSignal<"auto" | "fixed">("auto")
  const [localAgreement, setLocalAgreement] = createSignal(true)
  const [obsPort, setObsPort] = createSignal(8787)
  const [feed, setFeed] = createSignal([
    {
      id: 1,
      ts: "02:51:12",
      lang: "JA",
      orig: "みなさん、こんにちは！今日の配信へようこそ。",
      trans: "سلام به همگی! به استریم امروز خیلی خوش آمدید.",
      saved: true,
    },
    {
      id: 2,
      ts: "02:51:19",
      lang: "EN",
      orig: "LocalAgreement-2 eliminates subtitle flicker in live conversations.",
      trans: "الگوریتم LocalAgreement-2 پرش و بازنویسی زیرنویس را در مکالمه زنده حذف می‌کند.",
      saved: false,
    },
  ])

  const obsUrl = () => `http://127.0.0.1:${obsPort()}/`

  const copy = async (text: string, label: string) => {
    try {
      await navigator.clipboard.writeText(text)
    } catch {
      /* fallback ignored */
    }
    props.onToast(`${label} copied`)
  }

  return (
    <div class="sv-main">
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("live_title")}</h2>
            <p class="sv-muted">{props.t("live_desc")}</p>
          </div>
          <div class="sv-row">
            <span class={`${glassClass("teal", { still: true })} sv-badge`}>Tier: {props.activeTier}</span>
            <button
              type="button"
              class={`${glassClass(listening() ? "coral" : "mint", { button: true, ripple: true })} g-btn`}
              onClick={() => {
                setListening(!listening())
                props.onToast(listening() ? "Live pipeline paused" : "Live WASAPI loopback active")
              }}
            >
              {listening() ? props.t("btn_stop_live") : props.t("btn_start_live")}
            </button>
            <button
              type="button"
              class={`${glassClass("white", { button: true, ripple: true })} g-btn`}
              onClick={() => props.onToast("Floating Sea Glass overlay toggled")}
            >
              {props.t("btn_open_overlay")}
            </button>
          </div>
        </div>

        <div class="sv-row">
          <button
            type="button"
            class={`${glassClass(localAgreement() ? "green" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
            aria-pressed={localAgreement()}
            onClick={() => setLocalAgreement(!localAgreement())}
          >
            LocalAgreement-2: {localAgreement() ? "ON" : "OFF"}
          </button>
          <button
            type="button"
            class={`${glassClass(vadMode() === "auto" ? "blue" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
            aria-pressed={vadMode() === "auto"}
            onClick={() => setVadMode(vadMode() === "auto" ? "fixed" : "auto")}
          >
            Adaptive VAD: {vadMode() === "auto" ? "Auto (3–8s)" : "Fixed"}
          </button>
          <button
            type="button"
            class={`${glassClass(liveDubbing() ? "amber" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
            aria-pressed={liveDubbing()}
            onClick={() => setLiveDubbing(!liveDubbing())}
          >
            Live Voice Dubbing + Ducking: {liveDubbing() ? "ON" : "OFF"}
          </button>
          <div class="sv-row" role="radiogroup" aria-label="Long-text subtitle layout">
            <For each={["wrap", "ellipsis", "shrink", "rollup"] as const}>
              {(mode) => (
                <button
                  type="button"
                  role="radio"
                  aria-checked={layoutMode() === mode}
                  class={`${glassClass(layoutMode() === mode ? "mint" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => setLayoutMode(mode)}
                >
                  {mode}
                </button>
              )}
            </For>
          </div>
        </div>
      </section>

      <div class="sv-grid-2">
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">Live Transcript Stream</h3>
            <span class={`${glassClass("blue", { still: true })} sv-badge`}>BiDi / RTL Verified</span>
          </div>
          <div class="sv-list sv-selectable">
            <For each={feed()}>
              {(item) => (
                <article class={`${glassClass("gray", { still: true })} sv-item-card`}>
                  <div class="sv-row sv-space">
                    <span class="sv-muted sv-mono">
                      {item.ts} · [{item.lang}]
                    </span>
                    <div class="sv-row">
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => copy(`${item.orig}\n${item.trans}`, "Sentence")}
                      >
                        {props.t("btn_copy")}
                      </button>
                      <button
                        type="button"
                        class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => props.onToast("Sent flashcard to AnkiConnect (127.0.0.1:8765)")}
                      >
                        + Anki
                      </button>
                    </div>
                  </div>
                  <div class="sv-bidi" dir="auto">
                    {item.orig}
                  </div>
                  <div class="sv-bidi" dir="auto" style={{ "font-weight": "700", "font-size": "15px" }}>
                    {item.trans}
                  </div>
                </article>
              )}
            </For>
          </div>
        </section>

        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">{props.t("obs_title")}</h3>
            <span class={`${glassClass("green", { still: true })} sv-badge`}>SSE Live · DNS Guarded</span>
          </div>
          <p class="sv-muted">
            Add this transparent RTL-ready Browser Source URL in OBS Studio, or open it from a phone/tablet on your local Wi-Fi.
          </p>
          <div class="sv-row">
            <div class="sv-field">
              <label for="obs-port">Local Server Port</label>
              <input
                id="obs-port"
                class="sv-input sv-mono"
                type="number"
                min={1024}
                max={65535}
                value={obsPort()}
                onInput={(e) => setObsPort(Number(e.currentTarget.value) || 8787)}
              />
            </div>
            <div class="sv-field">
              <label for="obs-url">Browser Source URL</label>
              <input id="obs-url" class="sv-input sv-mono" type="text" readOnly value={obsUrl()} />
            </div>
          </div>
          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass("mint", { button: true, ripple: true })} g-btn`}
              onClick={() => copy(obsUrl(), "OBS URL")}
            >
              Copy OBS URL
            </button>
            <button
              type="button"
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn`}
              onClick={() =>
                setFeed((prev) => [
                  ...prev,
                  {
                    id: prev.length + 1,
                    ts: new Date().toTimeString().slice(0, 8),
                    lang: "EN",
                    orig: "SeaVoice live subtitle test pushed over SSE.",
                    trans: "تست زنده زیرنویس SeaVoice از طریق سرور SSE ارسال شد.",
                    saved: false,
                  },
                ])
              }
            >
              Push Test Cue
            </button>
          </div>
        </section>
      </div>
    </div>
  )
}
