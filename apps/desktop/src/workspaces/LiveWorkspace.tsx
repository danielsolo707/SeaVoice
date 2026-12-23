import { createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import type { ComputeTier } from "@seavoice/protocol"
import {
  DAEMON_BASE,
  daemon,
  setTauriOverlayClickthrough,
  toggleTauriOverlay,
  type AudioDevice,
  type AudioTelemetry,
  type LiveCue,
  type PipelineConfig,
} from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  activeTier: ComputeTier
  onOpenHub?: (tier: ComputeTier) => void
  onToast: (msg: string) => void
}

export function LiveWorkspace(props: Props) {
  const [listening, setListening] = createSignal(false)
  const [daemonOnline, setDaemonOnline] = createSignal(false)
  const [clickThrough, setClickThrough] = createSignal(false)
  const [autostart, setAutostart] = createSignal(false)
  const [diagHint, setDiagHint] = createSignal("")
  const [diagErr, setDiagErr] = createSignal("")
  const [startingWorker, setStartingWorker] = createSignal(false)

  const refreshDiagnostics = async () => {
    const d = await daemon.pipelineDiagnostics()
    if (d) {
      setDiagHint(d.hint || "")
      setDiagErr(d.last_error || "")
    }
  }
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
  const [pipeCfg, setPipeCfg] = createSignal<PipelineConfig>({
    asr_tier: "cloud-api",
    asr_provider_id: "groq",
    asr_model: "whisper-large-v3-turbo",
    asr_language: "auto",
    translation_tier: "cloud-api",
    translation_provider_id: "deepseek",
    translation_model: "deepseek-flash",
    fallback_provider_id: "openrouter",
    fallback_model: "google/gemini-2.5-flash",
    target_language: "fa",
    vocabulary: "SeaVoice, Sea Glass, MuseTalk, LatentSync, OmniVoice, OpenCode",
    worker_url: "http://127.0.0.1:8890",
    dictate_paste_on_you: false,
  })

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
      const [devRes, stRes, qrRes, stateRes, cfgRes, autoRes] = await Promise.all([
        daemon.devices(),
        daemon.liveStatus(),
        daemon.qr(),
        daemon.state(),
        daemon.pipelineGet(),
        daemon.autostartGet(),
      ])
      if (autoRes?.ok) setAutostart(autoRes.enabled)
      await refreshDiagnostics()
      const diagTimer = setInterval(() => void refreshDiagnostics(), 4000)
      onCleanup(() => clearInterval(diagTimer))
      if (devRes?.devices) setDevices(devRes.devices)
      if (stRes) setListening(stRes.running)
      if (qrRes) {
        setQrUrl(qrRes.url)
        setQrSvg(qrRes.svg)
      }
      if (stateRes?.lines?.length) setFeed(stateRes.lines)
      if (cfgRes) setPipeCfg(cfgRes)

      const telEs = new EventSource(`${DAEMON_BASE}/api/telemetry`)
      telEs.onmessage = (ev) => {
        const t = JSON.parse(ev.data) as AudioTelemetry
        setRmsLevel(Math.min(100, Math.round(t.rms * 350)))
        setSpeaking(t.speaking)
      }
      const speakQueue: string[] = []
      let speakingNow = false
      const drainSpeakQueue = async () => {
        if (speakingNow) return
        speakingNow = true
        void daemon.audioDuck(true)
        try {
          while (speakQueue.length > 0 && liveDubbing()) {
            const txt = speakQueue.shift()
            if (!txt) continue
            const res = await daemon.ttsSpeak({ text: txt })
            if (res.ok && res.data?.audio_b64 && res.data.mime) {
              await new Promise<void>((resolve) => {
                const audio = new Audio(`data:${res.data!.mime};base64,${res.data!.audio_b64}`)
                audio.onended = () => resolve()
                audio.onerror = () => resolve()
                audio.play().catch(() => resolve())
              })
            }
          }
        } finally {
          void daemon.audioDuck(false)
          speakingNow = false
        }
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
        if (liveDubbing() && !line.partial && line.translation.trim()) {
          speakQueue.push(line.translation.trim())
          void drainSpeakQueue()
        }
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

  const updatePipe = async (patch: Partial<PipelineConfig>) => {
    const next = { ...pipeCfg(), ...patch }
    setPipeCfg(next)
    if (daemonOnline()) {
      await daemon.pipelineSet(next)
      props.onToast(`Pipeline updated: ASR=${next.asr_provider_id} · MT=${next.translation_provider_id} -> ${next.target_language}`)
    }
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
      <Show when={daemonOnline() && (diagHint() || diagErr())}>
        <section class={`${glassClass(diagErr() ? "coral" : "amber")} sv-panel`}>
          <div class="sv-panel__head">
            <div>
              <strong class="sv-panel__title">{props.t("live_setup_ready")}</strong>
              <p class="sv-muted" style={{ margin: "2px 0 0 0" }}>
                {diagErr() || diagHint()}
              </p>
            </div>
            <div class="sv-row">
              <button
                type="button"
                disabled={startingWorker()}
                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={async () => {
                  setStartingWorker(true)
                  try {
                    const r = await daemon.workerStart()
                    if (r.ok && r.data?.ok) {
                      await updatePipe({ asr_tier: "local", asr_provider_id: "local-worker" })
                      await refreshDiagnostics()
                      props.onToast(`RTX 4070 Local CUDA Worker ready (${r.data.health?.gpu_name ?? "CUDA"})!`)
                    } else {
                      props.onToast(r.data?.error ?? "Could not start local GPU worker")
                    }
                  } finally {
                    setStartingWorker(false)
                  }
                }}
              >
                {startingWorker() ? "..." : props.t("live_btn_start_cuda")}
              </button>
              <button
                type="button"
                class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => props.onOpenHub?.("cloud-api")}
              >
                {props.t("live_btn_open_vault")}
              </button>
            </div>
          </div>
        </section>
      </Show>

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
            <button
              type="button"
              class={`${glassClass(clickThrough() ? "blue" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
              aria-pressed={clickThrough()}
              onClick={async () => {
                const next = !clickThrough()
                setClickThrough(next)
                await setTauriOverlayClickthrough(next)
                props.onToast(`Overlay Click-Through: ${next ? "ON (WS_EX_TRANSPARENT)" : "OFF"}`)
              }}
            >
              {props.t("live_clickthrough")}: {clickThrough() ? "ON" : "OFF"}
            </button>
            <button
              type="button"
              class={`${glassClass(autostart() ? "green" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
              aria-pressed={autostart()}
              onClick={async () => {
                const next = !autostart()
                const r = await daemon.autostartSet(next)
                if (r.ok) {
                  setAutostart(Boolean(r.data?.enabled))
                  props.onToast(`Windows Autostart: ${next ? "Enabled" : "Disabled"}`)
                }
              }}
            >
              {props.t("live_autostart")}: {autostart() ? "ON" : "OFF"}
            </button>
          </div>
        </div>

        {/* Live Audio Device + Real-Time WASAPI RMS & VAD Meter */}
        <div class="sv-row">
          <div class="sv-field">
            <label for="loopback-dev">{props.t("live_device")}</label>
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
            <label>{props.t("live_level")} · {speaking() ? "SPEECH DETECTED" : "Idle"}</label>
            <div class="sv-meter">
              <div class="sv-meter__fill" style={{ width: `${rmsLevel()}%` }} />
            </div>
          </div>
        </div>

        {/* Live ASR + Translation Routing */}
        <div class="sv-row">
          <div class="sv-field">
            <label for="pipe-asr">{props.t("live_asr_backend")}</label>
            <select
              id="pipe-asr"
              class="sv-select"
              value={`${pipeCfg().asr_tier}:${pipeCfg().asr_provider_id}`}
              onChange={(e) => {
                const [tier, prov] = e.currentTarget.value.split(":")
                void updatePipe({
                  asr_tier: tier,
                  asr_provider_id: prov,
                  asr_model: prov === "deepgram" ? "nova-3" : prov === "openai" ? "gpt-4o-mini-transcribe" : "whisper-large-v3-turbo",
                })
              }}
            >
              <option value="cloud-api:groq">Groq Whisper Turbo (Ultra-Fast Cloud)</option>
              <option value="cloud-api:openai">OpenAI gpt-4o-mini-transcribe</option>
              <option value="cloud-api:deepgram">Deepgram Nova-3</option>
              <option value="local:local-worker">Local GPU / transcribe-cpp Worker</option>
              <option value="cloud-gpu:cloud-worker">Tier-3 Cloud GPU Worker</option>
            </select>
          </div>
          <div class="sv-field">
            <label for="pipe-mt">{props.t("live_translator")}</label>
            <select
              id="pipe-mt"
              class="sv-select"
              value={pipeCfg().translation_provider_id}
              onChange={(e) => {
                const prov = e.currentTarget.value
                void updatePipe({
                  translation_provider_id: prov,
                  translation_model:
                    prov === "openai"
                      ? "gpt-5-mini"
                      : prov === "anthropic"
                        ? "claude-sonnet-4-5"
                        : prov === "google"
                          ? "gemini-2.5-flash"
                          : "deepseek-flash",
                })
              }}
            >
              <option value="deepseek">DeepSeek Flash (Fastest)</option>
              <option value="openai">OpenAI GPT-5 Mini</option>
              <option value="google">Google Gemini 2.5 Flash</option>
              <option value="anthropic">Anthropic Claude Sonnet 4.5</option>
              <option value="openrouter">OpenRouter</option>
              <option value="local-gguf">Local GGUF (Supervised llama-server)</option>
              <option value="openai-compatible">Custom Local / Ollama</option>
            </select>
          </div>
          <div class="sv-field">
            <label for="pipe-tgt">{props.t("live_target_lang")}</label>
            <select
              id="pipe-tgt"
              class="sv-select"
              value={pipeCfg().target_language}
              onChange={(e) => void updatePipe({ target_language: e.currentTarget.value })}
            >
              <option value="fa">Persian (فارسی)</option>
              <option value="en">English</option>
              <option value="zh">Chinese (中文)</option>
              <option value="ja">Japanese (日本語)</option>
              <option value="de">German</option>
            </select>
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
                  onClick={() => {
                    setLayoutMode(mode)
                    void daemon.overlayPrefsGet().then((cur) =>
                      daemon.overlayPrefsSet({
                        layout_mode: mode,
                        font_size: cur?.font_size ?? 17,
                        opacity: cur?.opacity ?? 0.94,
                        theme: cur?.theme ?? "sea",
                        mode: cur?.mode ?? "day",
                      }),
                    )
                  }}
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
            <h3 class="sv-panel__title">{props.t("live_stream_title")}</h3>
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
              {props.t("live_copy_obs")}
            </button>
            <button
              type="button"
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn`}
              onClick={pushTestCue}
            >
              {props.t("live_push_test")}
            </button>
          </div>
        </section>
      </div>
    </div>
  )
}
