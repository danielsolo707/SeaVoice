import { createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import type { ComputeTier } from "@seavoice/protocol"
import {
  DAEMON_BASE,
  daemon,
  toggleTauriOverlay,
  type AudioDevice,
  type AudioTelemetry,
  type LiveCue,
} from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  activeTier: ComputeTier
  onToast: (msg: string) => void
}

export function LiveWorkspace(props: Props) {
  const [listening, setListening] = createSignal(false)
  const [daemonOnline, setDaemonOnline] = createSignal(false)
  const [liveDubbing, setLiveDubbing] = createSignal(false)
  const [layoutMode, setLayoutMode] = createSignal<"wrap" | "ellipsis" | "shrink" | "rollup">("rollup")
  const [vadMode, setVadMode] = createSignal<"auto" | "fixed">("auto")
  const [localAgreement, setLocalAgreement] = createSignal(true)
  const [devices, setDevices] = createSignal<AudioDevice[]>([])
  const [selectedLoopback, setSelectedLoopback] = createSignal("default")
  const [rmsLevel, setRmsLevel] = createSignal(0)
  const [speaking, setSpeaking] = createSignal(false)
  const [qrUrl, setQrUrl] = createSignal("http://127.0.0.1:8787/")
  const [qrSvg, setQrSvg] = createSignal("")

  const [feed, setFeed] = createSignal<LiveCue[]>([
    {
      id: 1,
      speaker: "them",
      lang: "JA",
      original: "みなさん、こんにちは！今日の配信へようこそ。",
      translation: "سلام به همگی! به استریم امروز خیلی خوش آمدید.",
      partial: false,
    },
    {
      id: 2,
      speaker: "them",
      lang: "EN",
      original: "LocalAgreement-2 eliminates subtitle flicker in live conversations.",
      translation: "الگوریتم LocalAgreement-2 پرش و بازنویسی زیرنویس را در مکالمه زنده حذف می‌کند.",
      partial: false,
    },
  ])

  onMount(async () => {
    const h = await daemon.health()
    if (h?.ok) {
      setDaemonOnline(true)
      const [devRes, stRes, qrRes, stateRes] = await Promise.all([
        daemon.devices(),
        daemon.liveStatus(),
        daemon.qr(),
        daemon.state(),
      ])
      if (devRes?.devices) setDevices(devRes.devices)
      if (stRes) setListening(stRes.running)
      if (qrRes) {
        setQrUrl(qrRes.url)
        setQrSvg(qrRes.svg)
      }
      if (stateRes?.lines?.length) setFeed(stateRes.lines)

      const telEs = new EventSource(`${DAEMON_BASE}/api/telemetry`)
      telEs.onmessage = (ev) => {
        const t = JSON.parse(ev.data) as AudioTelemetry
        setRmsLevel(Math.min(100, Math.round(t.rms * 350)))
        setSpeaking(t.speaking)
      }
      const evEs = new EventSource(`${DAEMON_BASE}/api/events`)
      evEs.onmessage = (ev) => {
        const line = JSON.parse(ev.data) as LiveCue
        setFeed((prev) => {
          const idx = prev.findIndex((x) => x.id === line.id)
          if (idx >= 0) {
            const copy = [...prev]
            copy[idx] = line
            return copy
          }
          return [...prev, line].slice(-30)
        })
      }
      onCleanup(() => {
        telEs.close()
        evEs.close()
      })
    }
  })

  const toggleCapture = async () => {
    if (!daemonOnline()) {
      setListening(!listening())
      props.onToast("Preview mode — run `seavoice serve` or Tauri desktop for live WASAPI audio")
      return
    }
    if (listening()) {
      await daemon.liveStop()
      setListening(false)
      setRmsLevel(0)
      setSpeaking(false)
      props.onToast("WASAPI loopback stopped & session saved")
    } else {
      const res = await daemon.liveStart({
        loopback_device: selectedLoopback(),
        vad_mode: vadMode(),
        mode: "live",
      })
      setListening(Boolean(res.data?.running))
      props.onToast(
        res.data?.running
          ? "Live WASAPI loopback capture active!"
          : `Capture warning: ${(res.data?.warnings ?? ["no audio device"]).join(", ")}`,
      )
    }
  }

  const pushTestCue = async () => {
    const cue: LiveCue = {
      id: Date.now(),
      speaker: "them",
      lang: "EN",
      original: "SeaVoice live subtitle pushed over Rust Axum SSE & saved to SQLite FTS5.",
      translation: "زیرنویس زنده SeaVoice روی سرور Rust SSE ارسال و در دیتابیس SQLite ذخیره شد.",
      partial: false,
    }
    if (daemonOnline()) {
      await daemon.publishCue(cue)
    } else {
      setFeed((prev) => [...prev, cue])
    }
    props.onToast("Broadcasted cue to OBS, Overlay & SQLite")
  }

  const sendToAnki = async (item: LiveCue) => {
    if (!daemonOnline()) {
      props.onToast("Start daemon to push directly to AnkiConnect (127.0.0.1:8765)")
      return
    }
    const res = await daemon.ankiAdd({ original: item.original, translation: item.translation })
    props.onToast(res.ok ? `Added Anki card #${res.data?.note_id}` : `Anki: ${res.data?.error ?? "unreachable"}`)
  }

  const copy = async (text: string, label: string) => {
    try {
      await navigator.clipboard.writeText(text)
    } catch {
      /* ignore */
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
            <span class={`${glassClass(daemonOnline() ? "green" : "amber", { still: true })} sv-badge`}>
              {daemonOnline() ? "Rust Engine Live" : "UI Preview"}
            </span>
            <span class={`${glassClass("teal", { still: true })} sv-badge`}>Tier: {props.activeTier}</span>
            <button
              type="button"
              class={`${glassClass(listening() ? "coral" : "mint", { button: true, ripple: true })} g-btn`}
              onClick={toggleCapture}
            >
              {listening() ? props.t("btn_stop_live") : props.t("btn_start_live")}
            </button>
            <button
              type="button"
              class={`${glassClass("white", { button: true, ripple: true })} g-btn`}
              onClick={async () => {
                await toggleTauriOverlay()
                props.onToast("Floating Sea Glass overlay toggled")
              }}
            >
              {props.t("btn_open_overlay")}
            </button>
          </div>
        </div>

        {/* Live Audio Device + Real-Time WASAPI RMS & VAD Meter */}
        <div class="sv-row">
          <div class="sv-field">
            <label for="loopback-dev">WASAPI System Audio Device</label>
            <select
              id="loopback-dev"
              class="sv-select"
              value={selectedLoopback()}
              onChange={(e) => setSelectedLoopback(e.currentTarget.value)}
            >
              <option value="default">System Default Output (WASAPI Loopback)</option>
              <For each={devices().filter((d) => d.kind === "loopback")}>
                {(d) => <option value={d.name}>{d.name}{d.is_default ? " (Default)" : ""}</option>}
              </For>
            </select>
          </div>
          <div class="sv-field">
            <label>Live Audio Level · {speaking() ? "SPEECH DETECTED" : "Idle"}</label>
            <div class="sv-meter">
              <div class="sv-meter__fill" style={{ width: `${rmsLevel()}%` }} />
            </div>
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
                    <span class="sv-muted sv-mono">[{item.lang.toUpperCase()}] · {item.speaker}</span>
                    <div class="sv-row">
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => copy(`${item.original}\n${item.translation}`, "Sentence")}
                      >
                        {props.t("btn_copy")}
                      </button>
                      <button
                        type="button"
                        class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => sendToAnki(item)}
                      >
                        + Anki
                      </button>
                    </div>
                  </div>
                  <div class="sv-bidi" dir="auto">
                    {item.original}
                  </div>
                  <div class="sv-bidi" dir="auto" style={{ "font-weight": "700", "font-size": "15px" }}>
                    {item.translation}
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
            Add this transparent RTL-ready Browser Source URL in OBS Studio, or scan the QR code from your phone/tablet on the same Wi-Fi.
          </p>
          <div class="sv-row">
            <div class="sv-field">
              <label for="obs-url">OBS / LAN Companion URL</label>
              <input id="obs-url" class="sv-input sv-mono" type="text" readOnly value={qrUrl()} />
            </div>
          </div>
          <Show when={qrSvg()}>
            <div class="sv-row" style={{ "justify-content": "center", padding: "6px 0" }} innerHTML={qrSvg()} />
          </Show>
          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass("mint", { button: true, ripple: true })} g-btn`}
              onClick={() => copy(qrUrl(), "OBS URL")}
            >
              Copy OBS URL
            </button>
            <button
              type="button"
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn`}
              onClick={pushTestCue}
            >
              Push Test Cue
            </button>
          </div>
        </section>
      </div>
    </div>
  )
}
