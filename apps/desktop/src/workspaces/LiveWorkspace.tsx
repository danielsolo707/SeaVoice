import { createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import type { ComputeTier } from "@seavoice/protocol"
import type { SettingsTab } from "../components/SettingsModal.js"
import {
  DAEMON_BASE,
  DEFAULT_OVERLAY_PREFS,
  daemon,
  setTauriOverlayClickthrough,
  toggleTauriOverlay,
  type AudioAppSession,
  type AudioTelemetry,
  type LiveCue,
  type PipelineConfig,
  type SessionSummary,
} from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  activeTier: ComputeTier
  pipeSummary?: PipelineConfig | null
  onPipelineChanged?: (cfg: PipelineConfig) => void
  onOpenSettings?: (tab: SettingsTab) => void
  onOpenHub?: (tier: ComputeTier) => void
  onToast: (msg: string) => void
}

export function LiveWorkspace(props: Props) {
  const [listening, setListening] = createSignal(false)
  const [daemonOnline, setDaemonOnline] = createSignal(false)
  const [diagHint, setDiagHint] = createSignal("")
  const [diagErr, setDiagErr] = createSignal("")
  const [dismissedDiag, setDismissedDiag] = createSignal("")
  const [overlayLocked, setOverlayLocked] = createSignal(false)
  const [rmsLevel, setRmsLevel] = createSignal(0)
  const [dbfs, setDbfs] = createSignal(-60)
  const [peakDbfs, setPeakDbfs] = createSignal(-60)
  const [activeDeviceName, setActiveDeviceName] = createSignal("")
  const [speaking, setSpeaking] = createSignal(false)
  const [searchQuery, setSearchQuery] = createSignal("")
  const [onlyFavorites, setOnlyFavorites] = createSignal(false)
  const [favorites, setFavorites] = createSignal<Record<number, boolean>>({})
  const [audioApps, setAudioApps] = createSignal<AudioAppSession[]>([])
  const [targetApp, setTargetApp] = createSignal<string>("all")
  const [summaryOpen, setSummaryOpen] = createSignal(false)
  const [summaryBusy, setSummaryBusy] = createSignal(false)
  const [summaryText, setSummaryText] = createSignal("")
  const [historyOpen, setHistoryOpen] = createSignal(false)
  const [historySessions, setHistorySessions] = createSignal<SessionSummary[]>([])
  const [historyQuery, setHistoryQuery] = createSignal("")
  const [selectedHistoryLines, setSelectedHistoryLines] = createSignal<
    Array<{ id: number; lang: string; original: string; translation: string }>
  >([])
  const [selectedHistoryId, setSelectedHistoryId] = createSignal<number | null>(null)
  const [pipeCfg, setPipeCfg] = createSignal<PipelineConfig>({
    asr_tier: "cloud-api",
    asr_provider_id: "groq",
    asr_model: "whisper-large-v3-turbo",
    asr_language: "auto",
    translation_tier: "local",
    translation_provider_id: "lmstudio",
    translation_model: "qwen2.5-7b-instruct",
    fallback_provider_id: "openrouter",
    fallback_model: "google/gemini-2.5-flash",
    target_language: "fa",
    vocabulary: "SeaVoice, Sea Glass, LM Studio, Qwen3-ASR, Parakeet, Whisper",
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

  const refreshDiagnostics = async () => {
    const [d, ov] = await Promise.all([daemon.pipelineDiagnostics(), daemon.overlayPrefsGet()])
    if (d) {
      setDiagHint(d.hint || "")
      setDiagErr(d.last_error || "")
    }
    if (ov) {
      setOverlayLocked(Boolean(ov.click_through))
    }
  }

  onMount(async () => {
    const h = await daemon.health()
    if (h?.ok) {
      setDaemonOnline(true)
      const [stRes, stateRes, cfgRes, appsRes] = await Promise.all([
        daemon.liveStatus(),
        daemon.state(),
        daemon.pipelineGet(),
        daemon.audioApps(),
      ])
      await refreshDiagnostics()
      const diagTimer = setInterval(() => void refreshDiagnostics(), 5000)
      onCleanup(() => clearInterval(diagTimer))

      if (stRes) {
        setListening(stRes.running)
        if (stRes.target_app) setTargetApp(stRes.target_app)
      }
      if (stateRes?.lines?.length) setFeed(stateRes.lines)
      if (cfgRes) {
        setPipeCfg(cfgRes)
        props.onPipelineChanged?.(cfgRes)
      }
      if (appsRes?.apps) setAudioApps(appsRes.apps)

      const telEs = new EventSource(`${DAEMON_BASE}/api/telemetry`)
      telEs.onmessage = (ev) => {
        const tel = JSON.parse(ev.data) as AudioTelemetry
        setRmsLevel(Math.min(100, Math.round(tel.rms * 350)))
        if (typeof tel.dbfs === "number") setDbfs(Math.round(tel.dbfs))
        if (typeof tel.peak_dbfs === "number") {
          setPeakDbfs((prev) => Math.max(Math.round(tel.peak_dbfs!), prev - 1))
        }
        if (tel.device_name) setActiveDeviceName(tel.device_name)
        setSpeaking(tel.speaking)
      }

      const evEs = new EventSource(`${DAEMON_BASE}/api/events`)
      evEs.onmessage = (ev) => {
        const line = JSON.parse(ev.data) as LiveCue
        if (line.id === 0 && line.lang === "clear") {
          setFeed([])
          return
        }
        setFeed((prev) => {
          const idx = prev.findIndex((x) => x.id === line.id)
          if (idx >= 0) {
            const copy = [...prev]
            copy[idx] = line
            return copy
          }
          return [...prev, line].slice(-120)
        })
      }

      onCleanup(() => {
        telEs.close()
        evEs.close()
      })
    }

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (summaryOpen()) {
          e.preventDefault()
          e.stopPropagation()
          setSummaryOpen(false)
        } else if (historyOpen()) {
          e.preventDefault()
          e.stopPropagation()
          setHistoryOpen(false)
        }
      }
    }
    window.addEventListener("keydown", onKey)
    onCleanup(() => window.removeEventListener("keydown", onKey))
  })

  const effectivePipe = () => props.pipeSummary ?? pipeCfg()

  const toggleCapture = async () => {
    if (!daemonOnline()) {
      setListening(!listening())
      props.onToast("Preview mode — run `seavoice serve` or Tauri desktop for live WASAPI audio")
      return
    }
    if (listening()) {
      const stopRes = await daemon.liveStop()
      setListening(false)
      setRmsLevel(0)
      setSpeaking(false)
      props.onToast(
        stopRes.data?.transcript_saved
          ? "Stopped & saved transcript bundle cleanly"
          : "Audio capture stopped & session saved",
      )
    } else {
      const appVal = targetApp()
      const res = await daemon.liveStart({
        loopback_device: localStorage.getItem("seavoice_audio_device") || "default",
        vad_mode: localStorage.getItem("seavoice_vad_mode") || "auto",
        mode: "live",
        target_app: appVal !== "all" ? appVal : undefined,
      })
      setListening(Boolean(res.data?.running))
      props.onToast(
        res.data?.running
          ? appVal !== "all"
            ? `Listening exclusively to ${appVal}`
            : "Live system audio capture active"
          : `Capture warning: ${(res.data?.warnings ?? ["no audio device"]).join(", ")}`,
      )
    }
  }

  const updateLanguages = async (patch: { asr_language?: string; target_language?: string }) => {
    const next = { ...effectivePipe(), ...patch }
    setPipeCfg(next)
    props.onPipelineChanged?.(next)
    if (daemonOnline()) {
      await daemon.pipelineSet(next)
      const src = (next.asr_language || "auto").toUpperCase()
      const tgt = (next.target_language || "en").toUpperCase()
      props.onToast(`Translation: ${src} → ${tgt}`)
    }
  }

  const swapLanguages = () => {
    const cur = effectivePipe()
    if (!cur.asr_language || cur.asr_language === "auto") return
    void updateLanguages({
      asr_language: cur.target_language,
      target_language: cur.asr_language,
    })
  }

  const sendToAnki = async (item: LiveCue) => {
    if (!daemonOnline()) {
      props.onToast("Start daemon to push directly to AnkiConnect")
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

  const activeDiagText = () => diagErr() || diagHint()

  const unlockOverlayNow = async () => {
    setOverlayLocked(false)
    await setTauriOverlayClickthrough(false)
    const cur = await daemon.overlayPrefsGet()
    await daemon.overlayPrefsSet({ ...(cur ?? DEFAULT_OVERLAY_PREFS), click_through: false })
    props.onToast("Overlay unlocked")
  }

  const toggleFavorite = (id: number) => {
    setFavorites((prev) => ({ ...prev, [id]: !prev[id] }))
  }

  const clearFeed = async () => {
    setFeed([])
    if (daemonOnline()) {
      await daemon.liveClear()
    }
    props.onToast("Live subtitles cleared")
  }

  const exportLive = async (fmt: "srt" | "vtt" | "jsonl" | "txt") => {
    let content = ""
    if (daemonOnline()) {
      const res = await daemon.liveExport(fmt)
      content = res?.content ?? ""
    }
    if (!content) {
      content = feed()
        .map((it) => `[${it.lang}] ${it.original}\n${it.translation}`)
        .join("\n\n")
    }
    const blob = new Blob([content], { type: "text/plain;charset=utf-8" })
    const url = URL.createObjectURL(blob)
    const a = document.createElement("a")
    a.href = url
    a.download = `seavoice-live-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-")}.${fmt}`
    a.click()
    URL.revokeObjectURL(url)
    props.onToast(`Exported live subtitles (.${fmt.toUpperCase()})`)
  }

  const filteredFeed = () => {
    const q = searchQuery().trim().toLowerCase()
    const favOnly = onlyFavorites()
    const favs = favorites()
    return feed().filter((item) => {
      if (favOnly && !favs[item.id]) return false
      if (!q) return true
      return item.original.toLowerCase().includes(q) || item.translation.toLowerCase().includes(q)
    })
  }

  const dbfsPercent = () => Math.max(0, Math.min(100, Math.round(((dbfs() + 60) / 60) * 100)))
  const peakPercent = () => Math.max(0, Math.min(100, Math.round(((peakDbfs() + 60) / 60) * 100)))

  const refreshAudioApps = async () => {
    const res = await daemon.audioApps()
    if (res?.apps) setAudioApps(res.apps)
  }

  const runLiveSummary = async () => {
    setSummaryOpen(true)
    setSummaryBusy(true)
    setSummaryText("")
    try {
      const r = await daemon.liveSummarize(effectivePipe().target_language)
      if (r.ok && r.data?.summary) {
        setSummaryText(r.data.summary)
      } else {
        setSummaryText(r.data?.error ?? "No finalized live subtitles to summarize yet.")
      }
    } finally {
      setSummaryBusy(false)
    }
  }

  const openHistoryModal = async () => {
    setHistoryOpen(true)
    setSelectedHistoryId(null)
    setSelectedHistoryLines([])
    const res = await daemon.sessions()
    if (res?.sessions) setHistorySessions(res.sessions)
  }

  const loadHistorySession = async (id: number) => {
    setSelectedHistoryId(id)
    const res = await daemon.sessionEntries(id)
    if (res?.entries) setSelectedHistoryLines(res.entries)
  }

  const filteredHistorySessions = () => {
    const q = historyQuery().trim().toLowerCase()
    return historySessions().filter(
      (s) => !q || s.title.toLowerCase().includes(q) || s.mode.toLowerCase().includes(q) || String(s.id).includes(q),
    )
  }

  return (
    <div class="sv-main">
      {/* Compact Setup Assistant / Error Banner (dismissible with ×) */}
      <Show when={daemonOnline() && activeDiagText() && activeDiagText() !== dismissedDiag()}>
        <section class={`${glassClass(diagErr() ? "coral" : "amber")} sv-panel sv-panel--slim`}>
          <div class="sv-panel__head">
            <p class="sv-muted" style={{ margin: 0, "font-weight": "600", flex: "1", "min-width": "220px" }}>
              {activeDiagText()}
            </p>
            <div class="sv-row" style={{ gap: "8px" }}>
              <button
                type="button"
                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => props.onOpenSettings?.("local")}
              >
                {props.t("set_tab_local")}
              </button>
              <button
                type="button"
                class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => props.onOpenHub?.("cloud-api")}
              >
                {props.t("live_btn_open_vault")}
              </button>
              <button
                type="button"
                class="sv-banner-close"
                aria-label="Dismiss alert"
                title="Dismiss"
                onClick={() => setDismissedDiag(activeDiagText())}
              >
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round">
                  <path d="M18 6 6 18M6 6l12 12" />
                </svg>
              </button>
            </div>
          </div>
        </section>
      </Show>

      {/* Calm, focused Hero Bar: Start Listening + Movie Glass Overlay + Quick Target Language */}
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <div class="sv-row" style={{ gap: "8px" }}>
              <span class={`sv-status-dot ${listening() ? "is-live" : daemonOnline() ? "is-ready" : ""}`} />
              <h2 class="sv-panel__title">{props.t("ws_live")}</h2>
            </div>
            <p class="sv-muted">{props.t("live_quiet_desc")}</p>
          </div>

          <div class="sv-row sv-live-hero-actions">
            {/* Per-App Audio Isolation Selector (All System Audio vs Specific App like Chrome / VLC) */}
            <select
              aria-label="Target audio app"
              title="Capture all system audio or filter to one specific app"
              class="sv-select sv-select--mini"
              style={{ "max-width": "165px" }}
              value={targetApp()}
              onFocus={() => void refreshAudioApps()}
              onChange={(e) => setTargetApp(e.currentTarget.value)}
            >
              <option value="all">All System Audio</option>
              <For each={audioApps()}>
                {(a) => (
                  <option value={a.process_name}>
                    {a.is_active ? "● " : ""}
                    {a.display_name}
                  </option>
                )}
              </For>
            </select>

            {/* Source → Target Language Pair Pill */}
            <div class="sv-lang-pair" role="group" aria-label={props.t("live_lang_pair")}>
              <select
                aria-label={props.t("live_source_lang")}
                title={props.t("live_source_lang")}
                class="sv-select sv-select--compact sv-lang-pair__sel"
                value={effectivePipe().asr_language || "auto"}
                onChange={(e) => void updateLanguages({ asr_language: e.currentTarget.value })}
              >
                <option value="auto">{props.t("lang_auto")}</option>
                <option value="zh">中文 (Chinese)</option>
                <option value="en">English</option>
                <option value="ja">日本語</option>
                <option value="fa">فارسی</option>
                <option value="ko">한국어</option>
                <option value="de">Deutsch</option>
                <option value="fr">Français</option>
                <option value="es">Español</option>
                <option value="ar">العربية</option>
                <option value="ru">Русский</option>
              </select>

              <button
                type="button"
                class="sv-lang-swap"
                title={props.t("live_swap_lang")}
                disabled={!effectivePipe().asr_language || effectivePipe().asr_language === "auto"}
                onClick={swapLanguages}
              >
                →
              </button>

              <select
                aria-label={props.t("live_target_lang")}
                title={props.t("live_target_lang")}
                class="sv-select sv-select--compact sv-lang-pair__sel"
                value={effectivePipe().target_language || "en"}
                onChange={(e) => void updateLanguages({ target_language: e.currentTarget.value })}
              >
                <option value="en">English</option>
                <option value="fa">فارسی</option>
                <option value="zh">中文 (Chinese)</option>
                <option value="ja">日本語</option>
                <option value="ko">한국어</option>
                <option value="de">Deutsch</option>
                <option value="fr">Français</option>
                <option value="es">Español</option>
                <option value="ar">العربية</option>
                <option value="ru">Русский</option>
              </select>
            </div>

            <Show when={overlayLocked()}>
              <button
                type="button"
                class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void unlockOverlayNow()}
              >
                Unlock Overlay
              </button>
            </Show>

            <button
              type="button"
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn`}
              onClick={async () => {
                await toggleTauriOverlay()
                props.onToast("Movie Glass Overlay toggled")
              }}
            >
              {props.t("btn_movie_overlay")}
            </button>

            <button
              type="button"
              class={`${glassClass(listening() ? "coral" : "mint", { button: true, ripple: true })} g-btn`}
              onClick={toggleCapture}
            >
              {listening() ? props.t("btn_stop_live") : props.t("btn_start_live")}
            </button>
          </div>
        </div>

        {/* Real dBFS + Peak-Hold Audio Level Strip + Hot-Swapped Device Name */}
        <div class="sv-audio-strip">
          <div class="sv-meter sv-meter--slim sv-meter--peak">
            <div class="sv-meter__fill" style={{ width: `${Math.max(rmsLevel(), dbfsPercent())}%` }} />
            <Show when={listening() && peakPercent() > 4}>
              <div class="sv-meter__peak" style={{ "inset-inline-start": `${peakPercent()}%` }} />
            </Show>
          </div>
          <span class="sv-muted sv-mono" style={{ "white-space": "nowrap", "font-size": "11.5px" }}>
            {listening() ? `${dbfs()} dBFS · ` : ""}
            {speaking() ? "SPEECH" : listening() ? "LISTENING" : "IDLE"}
            {activeDeviceName() ? ` · ${activeDeviceName()}` : ""}
          </span>
        </div>
      </section>

      {/* Full-width, distraction-free Live Transcript Stream with Search, Favorites & Quick Export */}
      <section class={`${glassClass("white")} sv-panel`}>
        <div class="sv-panel__head">
          <div class="sv-row" style={{ gap: "10px" }}>
            <h3 class="sv-panel__title">{props.t("live_stream_title")}</h3>
            <button
              type="button"
              class={`${glassClass("gray", { button: true, ripple: true })} sv-badge sv-badge--btn`}
              onClick={() => props.onOpenSettings?.("pipeline")}
              title={props.t("set_tab_pipeline")}
            >
              {props.t("live_active_engine")}: {effectivePipe().translation_provider_id} · {effectivePipe().translation_model}
            </button>
          </div>

          <div class="sv-row sv-live-toolbar" style={{ gap: "6px" }}>
            <input
              type="search"
              class="sv-input sv-input--compact"
              placeholder="Search live subtitles..."
              aria-label="Search live subtitles"
              value={searchQuery()}
              onInput={(e) => setSearchQuery(e.currentTarget.value)}
            />
            <button
              type="button"
              class={`${glassClass(onlyFavorites() ? "amber" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
              title="Show bookmarked sentences only"
              onClick={() => setOnlyFavorites((v) => !v)}
            >
              ★ {Object.values(favorites()).filter(Boolean).length || ""}
            </button>
            <button
              type="button"
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
              title="Summarize this live session with AI"
              onClick={() => void runLiveSummary()}
            >
              AI Summary
            </button>
            <button
              type="button"
              class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
              title="Browse past recorded live sessions"
              onClick={() => void openHistoryModal()}
            >
              History
            </button>
            <select
              aria-label="Export live subtitles"
              class="sv-select sv-select--mini"
              value=""
              onChange={(e) => {
                const v = e.currentTarget.value as "srt" | "vtt" | "jsonl" | "txt" | ""
                if (v) {
                  void exportLive(v)
                  e.currentTarget.value = ""
                }
              }}
            >
              <option value="">Export</option>
              <option value="srt">SRT Subtitles</option>
              <option value="vtt">WebVTT (.vtt)</option>
              <option value="jsonl">JSONL (.jsonl)</option>
              <option value="txt">Plain Text (.txt)</option>
            </select>
            <button
              type="button"
              class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={() => void clearFeed()}
            >
              Clear
            </button>
          </div>
        </div>

        <div class="sv-list sv-selectable">
          <For
            each={filteredFeed()}
            fallback={<p class="sv-muted">{searchQuery() || onlyFavorites() ? "No matching subtitles." : props.t("live_empty_hint")}</p>}
          >
            {(item) => {
              const isFav = () => Boolean(favorites()[item.id])
              return (
                <article class={`${glassClass(isFav() ? "amber" : "gray", { still: true })} sv-item-card sv-cue-card`}>
                  <div class="sv-row sv-space">
                    <div class="sv-row" style={{ gap: "6px" }}>
                      <span class="sv-muted sv-mono">[{item.lang.toUpperCase()}]</span>
                      <Show when={item.partial}>
                        <span class="sv-mini-tag">Streaming...</span>
                      </Show>
                    </div>
                    <div class="sv-row sv-cue-actions">
                      <button
                        type="button"
                        class={`${glassClass(isFav() ? "amber" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        title="Bookmark sentence"
                        onClick={() => toggleFavorite(item.id)}
                      >
                        {isFav() ? "★" : "☆"}
                      </button>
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
                  <div class="sv-muted sv-bidi" dir="auto">
                    {item.original}
                  </div>
                  <div
                    class="sv-bidi"
                    dir="auto"
                    style={{
                      "font-weight": item.partial ? "500" : "700",
                      "font-style": item.partial ? "italic" : "normal",
                      "font-size": "16px",
                    }}
                  >
                    {item.translation}
                  </div>
                </article>
              )
            }}
          </For>
        </div>
      </section>

      {/* LIVE AI SUMMARY MODAL */}
      <Show when={summaryOpen()}>
        <Portal>
        <div
          class="sv-modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="Live Session AI Summary"
          onClick={(e) => {
            if (e.target === e.currentTarget) setSummaryOpen(false)
          }}
        >
          <div class={`${glassClass("white", { still: true })} sv-picker-modal`} style={{ width: "min(620px, calc(100vw - 32px))" }}>
            <header class="sv-settings-head">
              <div>
                <h2 class="sv-settings-head__title" style={{ "font-size": "17px" }}>
                  Live Session AI Summary
                </h2>
                <p class="sv-muted">Generated with {effectivePipe().translation_model}</p>
              </div>
              <button type="button" class="g-dialog__close" aria-label="Close" onClick={() => setSummaryOpen(false)}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                  <path d="M18 6 6 18M6 6l12 12" />
                </svg>
              </button>
            </header>
            <div class="sv-picker-list sv-selectable">
              <Show when={!summaryBusy()} fallback={<p class="sv-muted">Summarizing live transcript...</p>}>
                <div class="sv-summary-box sv-bidi" dir="auto">
                  {summaryText()}
                </div>
              </Show>
            </div>
            <div class="sv-row sv-space">
              <button
                type="button"
                class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void runLiveSummary()}
              >
                Regenerate
              </button>
              <button
                type="button"
                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => copy(summaryText(), "AI Summary")}
              >
                Copy Summary
              </button>
            </div>
          </div>
        </div>
        </Portal>
      </Show>

      {/* LIVE SESSION HISTORY MODAL */}
      <Show when={historyOpen()}>
        <Portal>
        <div
          class="sv-modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label="Past Live Sessions History"
          onClick={(e) => {
            if (e.target === e.currentTarget) setHistoryOpen(false)
          }}
        >
          <div class={`${glassClass("white", { still: true })} sv-picker-modal`}>
            <header class="sv-settings-head">
              <div class="sv-row" style={{ gap: "10px" }}>
                <h2 class="sv-settings-head__title" style={{ "font-size": "17px" }}>
                  Live Transcript History
                </h2>
                <input
                  type="search"
                  class="sv-input sv-input--compact"
                  placeholder="Filter sessions..."
                  value={historyQuery()}
                  onInput={(e) => setHistoryQuery(e.currentTarget.value)}
                />
              </div>
              <button type="button" class="g-dialog__close" aria-label="Close" onClick={() => setHistoryOpen(false)}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                  <path d="M18 6 6 18M6 6l12 12" />
                </svg>
              </button>
            </header>

            <div class="sv-history-split">
              <div class="sv-group-card sv-history-list">
                <For
                  each={filteredHistorySessions()}
                  fallback={<div class="sv-list-row"><span class="sv-muted">No recorded sessions yet.</span></div>}
                >
                  {(s) => (
                    <div
                      class={`sv-list-row sv-list-row--interactive ${selectedHistoryId() === s.id ? "is-selected" : ""}`}
                      onClick={() => void loadHistorySession(s.id)}
                    >
                      <div class="sv-list-row__main">
                        <strong>
                          #{s.id} · {s.title}
                        </strong>
                        <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                          {s.mode} · {s.entry_count} lines · {new Date(s.started * 1000).toLocaleString()}
                        </span>
                      </div>
                      <span class="sv-chevron">›</span>
                    </div>
                  )}
                </For>
              </div>

              <div class="sv-picker-list sv-selectable">
                <Show
                  when={selectedHistoryId() !== null}
                  fallback={<p class="sv-muted">Select a past session on the left to inspect or export its subtitles.</p>}
                >
                  <div class="sv-row sv-space" style={{ "margin-bottom": "6px" }}>
                    <strong>Session #{selectedHistoryId()} ({selectedHistoryLines().length} lines)</strong>
                    <div class="sv-row" style={{ gap: "6px" }}>
                      <button
                        type="button"
                        class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={async () => {
                          const exp = await daemon.exportSession(selectedHistoryId()!, "srt")
                          if (exp?.content) {
                            const blob = new Blob([exp.content], { type: "text/plain;charset=utf-8" })
                            const u = URL.createObjectURL(blob)
                            const a = document.createElement("a")
                            a.href = u
                            a.download = `seavoice-session-${selectedHistoryId()}.srt`
                            a.click()
                            URL.revokeObjectURL(u)
                            props.onToast("Exported SRT")
                          }
                        }}
                      >
                        Export SRT
                      </button>
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={async () => {
                          const exp = await daemon.exportSession(selectedHistoryId()!, "md")
                          if (exp?.content) void copy(exp.content, "Markdown transcript")
                        }}
                      >
                        Copy MD
                      </button>
                    </div>
                  </div>
                  <div class="sv-group-card">
                    <For each={selectedHistoryLines()}>
                      {(ln) => (
                        <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "3px" }}>
                          <span class="sv-muted sv-bidi" dir="auto" style={{ "font-size": "12px" }}>
                            [{ln.lang.toUpperCase()}] {ln.original}
                          </span>
                          <span class="sv-bidi" dir="auto" style={{ "font-weight": "700", "font-size": "13.5px" }}>
                            {ln.translation}
                          </span>
                        </div>
                      )}
                    </For>
                  </div>
                </Show>
              </div>
            </div>
          </div>
        </div>
        </Portal>
      </Show>
    </div>
  )
}
