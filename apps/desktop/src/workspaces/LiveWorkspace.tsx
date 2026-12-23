import { createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import { closeStalePartials, TtsQueue, wrapCueText, type ComputeTier } from "@seavoice/protocol"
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
  const tf = (k: string, vars: Record<string, string>) =>
    Object.entries(vars).reduce((acc, [name, v]) => acc.replaceAll(`{${name}}`, v), props.t(k))
  const [showMore, setShowMore] = createSignal(false)
  const [ttsOn, setTtsOn] = createSignal(localStorage.getItem("seavoice_tts") === "true")
  const ttsQueue = new TtsQueue(
    {
      speak: (item, rate, onEnd) => {
        if (!("speechSynthesis" in window) || typeof SpeechSynthesisUtterance === "undefined") {
          onEnd()
          return
        }
        const langMap: Record<string, string> = {
          fa: "fa-IR",
          en: "en-US",
          zh: "zh-CN",
          ja: "ja-JP",
          ko: "ko-KR",
          de: "de-DE",
          fr: "fr-FR",
          es: "es-ES",
          ar: "ar-SA",
          ru: "ru-RU",
        }
        const utterance = new SpeechSynthesisUtterance(item.text)
        utterance.lang = langMap[item.lang] ?? item.lang
        const voice = window.speechSynthesis
          .getVoices()
          .find((candidate) => candidate.lang.toLowerCase().startsWith(item.lang))
        if (voice) utterance.voice = voice
        utterance.rate = rate
        utterance.onend = onEnd
        utterance.onerror = onEnd
        window.speechSynthesis.speak(utterance)
      },
      cancel: () => {
        if ("speechSynthesis" in window) window.speechSynthesis.cancel()
      },
    },
    {
      maxPending: 3,
      onDuckChange: (ducking) => {
        if (daemonOnline()) {
          void daemon.audioDuck(ducking)
        }
      },
    },
  )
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
  const [lookupOpen, setLookupOpen] = createSignal(false)
  const [lookupBusy, setLookupBusy] = createSignal(false)
  const [lookupError, setLookupError] = createSignal("")
  const [lookupContext, setLookupContext] = createSignal<{ word: string; original: string; translation: string; lang: string } | null>(null)
  const [lookupEntry, setLookupEntry] = createSignal<{
    word: string
    lemma: string
    pronunciation: string
    part_of_speech: string
    meaning: string
    context_translation: string
    example: string
  } | null>(null)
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
    glossary_pairs: [],
    worker_url: "http://127.0.0.1:8890",
    dictate_paste_on_you: false,
  })

  const [feed, setFeed] = createSignal<LiveCue[]>([])
  const [retranslatingId, setRetranslatingId] = createSignal<number | null>(null)
  const [liveMetrics, setLiveMetrics] = createSignal<{
    asrMs: number
    ttftMs: number
    mtMs: number
    hits: number
    misses: number
  }>({ asrMs: 0, ttftMs: 0, mtMs: 0, hits: 0, misses: 0 })

  const refreshDiagnostics = async () => {
    const [d, ov] = await Promise.all([daemon.pipelineDiagnostics(), daemon.overlayPrefsGet()])
    if (d) {
      setDiagHint(d.hint || "")
      setDiagErr(d.last_error || "")
      setLiveMetrics({
        asrMs: d.last_asr_elapsed_ms ?? 0,
        ttftMs: d.last_translate_ttft_ms ?? 0,
        mtMs: d.last_translate_ms ?? 0,
        hits: d.translate_cache_hits ?? 0,
        misses: d.translate_cache_misses ?? 0,
      })
    }
    if (ov) {
      setOverlayLocked(Boolean(ov.click_through))
    }
  }

  const cacheHitRate = () => {
    const m = liveMetrics()
    const total = m.hits + m.misses
    return total > 0 ? Math.round((m.hits / total) * 100) : null
  }

  const hasLiveMetrics = () => {
    const m = liveMetrics()
    return m.asrMs > 0 || m.ttftMs > 0 || m.mtMs > 0 || m.hits + m.misses > 0
  }

  const retranslateCue = async (
    item: LiveCue,
    preset?: "anime" | "daily" | "esports" | "technical",
  ) => {
    if (!daemonOnline() || item.partial || retranslatingId() !== null) return
    setRetranslatingId(item.id)
    const res = await daemon.retranslateLine({ id: item.id, preset })
    setRetranslatingId(null)
    if (res.ok && res.data?.ok && res.data.translation) {
      const nextTr = res.data.translation
      setFeed((prev) =>
        prev.map((x) => (x.id === item.id ? { ...x, translation: nextTr, partial: false } : x)),
      )
      props.onToast(tf("live_retranslated", { ms: String(res.data.elapsed_ms ?? 0) }))
      void refreshDiagnostics()
    } else {
      props.onToast(tf("live_retranslate_failed", { reason: res.data?.error || "unavailable" }))
    }
  }

  const effectivePipe = () => props.pipeSummary ?? pipeCfg()

  const stopTts = () => {
    ttsQueue.clear()
  }

  const speakTranslation = (line: LiveCue) => {
    if (!ttsOn() || line.partial || !line.translation.trim()) return
    const target = (effectivePipe().target_language || "en").toLowerCase()
    ttsQueue.enqueue({ id: line.id, text: line.translation, lang: target })
  }

  const toggleTts = () => {
    const next = !ttsOn()
    if (next && (!("speechSynthesis" in window) || typeof SpeechSynthesisUtterance === "undefined")) {
      props.onToast(props.t("live_tts_unavailable"))
      return
    }
    setTtsOn(next)
    localStorage.setItem("seavoice_tts", String(next))
    if (!next) stopTts()
    props.onToast(props.t(next ? "live_tts_on" : "live_tts_off"))
  }

  onMount(() => {
    let disposed = false
    let diagTimer: ReturnType<typeof setInterval> | undefined
    let silenceTimer: ReturnType<typeof setInterval> | undefined
    let telEs: EventSource | undefined
    let evEs: EventSource | undefined

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        if (lookupOpen()) {
          e.preventDefault()
          e.stopPropagation()
          setLookupOpen(false)
        } else if (summaryOpen()) {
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

    onCleanup(() => {
      disposed = true
      if (diagTimer) clearInterval(diagTimer)
      if (silenceTimer) clearInterval(silenceTimer)
      telEs?.close()
      evEs?.close()
      stopTts()
      window.removeEventListener("keydown", onKey)
    })

    void (async () => {
      const h = await daemon.health()
      if (disposed || !h?.ok) return
      setDaemonOnline(true)
      const [stRes, stateRes, cfgRes, appsRes] = await Promise.all([
        daemon.liveStatus(),
        daemon.state(),
        daemon.pipelineGet(),
        daemon.audioApps(),
      ])
      if (disposed) return
      await refreshDiagnostics()
      if (disposed) return
      diagTimer = setInterval(() => void refreshDiagnostics(), 5000)
      // A partial cue abandoned by long silence closes itself instead of
      // streaming forever; history stays in the feed.
      silenceTimer = setInterval(() => {
        setFeed((prev) =>
          closeStalePartials(
            prev.map((l) => ({ ...l, updated_at: l.updated_at ?? 0 })),
            Date.now(),
          ),
        )
      }, 1000)

      if (stRes) {
        setListening(stRes.running)
        if (stRes.target_app) setTargetApp(stRes.target_app)
      }
      if (stateRes?.lines?.length) {
        const now = Date.now()
        setFeed(stateRes.lines.map((l) => ({ ...l, updated_at: now })))
      }
      if (cfgRes) {
        setPipeCfg(cfgRes)
        props.onPipelineChanged?.(cfgRes)
      }
      if (appsRes?.apps) setAudioApps(appsRes.apps)

      telEs = new EventSource(`${DAEMON_BASE}/api/telemetry`)
      telEs.onmessage = (ev) => {
        let tel: AudioTelemetry
        try {
          tel = JSON.parse(ev.data) as AudioTelemetry
        } catch {
          return
        }
        setRmsLevel(Math.min(100, Math.round(tel.rms * 350)))
        if (typeof tel.dbfs === "number") setDbfs(Math.round(tel.dbfs))
        if (typeof tel.peak_dbfs === "number") {
          setPeakDbfs((prev) => Math.max(Math.round(tel.peak_dbfs!), prev - 1))
        }
        if (tel.device_name) setActiveDeviceName(tel.device_name)
        setSpeaking(tel.speaking)
      }

      evEs = new EventSource(`${DAEMON_BASE}/api/events`)
      evEs.onmessage = (ev) => {
        let parsed: LiveCue
        try {
          parsed = JSON.parse(ev.data) as LiveCue
        } catch {
          return
        }
        const line = { ...parsed, updated_at: Date.now() }
        if (line.id === 0 && line.lang === "clear") {
          setFeed([])
          ttsQueue.resetHistory()
          return
        }
        speakTranslation(line)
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
    })()
  })

  const toggleCapture = async () => {
    if (!daemonOnline()) {
      setListening(!listening())
      props.onToast(props.t("toast_preview_mode"))
      return
    }
    if (listening()) {
      const stopRes = await daemon.liveStop()
      stopTts()
      setListening(false)
      setRmsLevel(0)
      setSpeaking(false)
props.onToast(props.t(stopRes.data?.transcript_saved ? "toast_stopped_saved" : "toast_stopped"))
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
            ? tf("toast_listening_app", { app: appVal })
            : props.t("toast_listening_all")
          : tf("toast_capture_failed", {
              reason: (res.data?.warnings ?? [props.t("toast_no_audio_device")]).join(", "),
            }),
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
      props.onToast(tf("toast_translation_pair", { src, tgt }))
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

  const splitInteractiveWords = (text: string): string[] => {
    if (typeof Intl !== "undefined" && "Segmenter" in Intl) {
      try {
        const seg = new Intl.Segmenter(undefined, { granularity: "word" })
        return Array.from(seg.segment(text), (s) => s.segment)
      } catch {
        /* fallback */
      }
    }
    return text.split(/(\s+)/)
  }

  const runWordLookup = async (rawToken: string, item: LiveCue) => {
    const clean = rawToken.replace(/^[\s.,!?;:"'«»“”‘’()[\]{}،؛؟。、！？…]+|[\s.,!?;:"'«»“”‘’()[\]{}،؛؟。、！？…]+$/g, "").trim()
    if (!clean) return
    setLookupContext({ word: clean, original: item.original, translation: item.translation, lang: item.lang })
    setLookupEntry(null)
    setLookupError("")
    setLookupOpen(true)
    setLookupBusy(true)
    const res = await daemon.lookupWord({
      word: clean,
      context: item.original,
      source_lang: item.lang || effectivePipe().asr_language || "auto",
      target_lang: effectivePipe().target_language || "en",
    })
    setLookupBusy(false)
    if (res.ok && res.data?.ok && res.data.entry) {
      setLookupEntry(res.data.entry)
    } else {
      setLookupError(res.data?.error || "Dictionary lookup unavailable right now.")
    }
  }

  const saveLookupToGlossary = async () => {
    const entry = lookupEntry()
    if (!entry || !entry.meaning) return
    const cur = effectivePipe()
    const nextPairs = [...(cur.glossary_pairs ?? [])]
    if (!nextPairs.some((p) => p.source.toLowerCase() === entry.word.toLowerCase())) {
      nextPairs.push({ source: entry.word.slice(0, 120), target: entry.meaning.slice(0, 120) })
    }
    const nextCfg: PipelineConfig = { ...cur, glossary_pairs: nextPairs.slice(0, 100) }
    setPipeCfg(nextCfg)
    props.onPipelineChanged?.(nextCfg)
    await daemon.pipelineSet(nextCfg)
    props.onToast(`Saved "${entry.word}" to glossary`)
  }

  const addLookupToAnki = async () => {
    const entry = lookupEntry()
    const ctx = lookupContext()
    if (!entry || !ctx) return
    const res = await daemon.ankiAdd({
      original: `${entry.word}${entry.pronunciation ? ` (${entry.pronunciation})` : ""}\n${ctx.original}`,
      translation: `${entry.meaning}${entry.part_of_speech ? ` [${entry.part_of_speech}]` : ""}\n${entry.context_translation || ctx.translation}`,
    })
    props.onToast(
      res.ok
        ? tf("toast_anki_added", { id: String(res.data?.note_id ?? "") })
        : tf("toast_anki_failed", { reason: res.data?.error || "AnkiConnect offline" }),
    )
  }

  const sendToAnki = async (item: LiveCue) => {
    if (!daemonOnline()) {
      props.onToast(props.t("toast_anki_offline"))
      return
    }
    const res = await daemon.ankiAdd({ original: item.original, translation: item.translation })
    props.onToast(
      res.ok
        ? tf("toast_anki_added", { id: String(res.data?.note_id ?? "") })
        : tf("toast_anki_failed", { reason: res.data?.error ?? "unreachable" }),
    )
  }

  const copy = async (text: string, label: string) => {
    try {
      await navigator.clipboard.writeText(text)
    } catch {
      /* ignore */
    }
    props.onToast(tf("toast_copied", { label }))
  }

  const activeDiagText = () => diagErr() || diagHint()

  const unlockOverlayNow = async () => {
    setOverlayLocked(false)
    await setTauriOverlayClickthrough(false)
    const cur = await daemon.overlayPrefsGet()
    await daemon.overlayPrefsSet({ ...(cur ?? DEFAULT_OVERLAY_PREFS), click_through: false })
    props.onToast(props.t("toast_overlay_unlocked"))
  }

  const toggleFavorite = (id: number) => {
    setFavorites((prev) => ({ ...prev, [id]: !prev[id] }))
  }

  const clearFeed = async () => {
    setFeed([])
    ttsQueue.resetHistory()
    if (daemonOnline()) {
      await daemon.liveClear()
    }
    props.onToast(props.t("toast_cleared"))
  }

  const exportLive = async (fmt: "srt" | "vtt" | "ass" | "jsonl" | "txt") => {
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
    props.onToast(tf("toast_exported", { fmt: fmt.toUpperCase() }))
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
        setSummaryText(r.data?.error ?? props.t("live_summary_none"))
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
                aria-label={props.t("live_dismiss")}
                title={props.t("live_dismiss")}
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
            {/* Secondary controls live behind "More" so a first-time user sees only language + Start. */}
            <Show when={showMore()}>
            <select
              aria-label={props.t("live_target_app")}
              title={props.t("live_target_app_hint")}
              class="sv-select sv-select--mini"
              style={{ "max-width": "165px" }}
              value={targetApp()}
              onFocus={() => void refreshAudioApps()}
              onChange={(e) => setTargetApp(e.currentTarget.value)}
            >
              <option value="all">{props.t("live_all_system_audio")}</option>
              <For each={audioApps()}>
                {(a) => (
                  <option value={a.process_name}>
                    {a.is_active ? "● " : ""}
                    {a.display_name}
                  </option>
                )}
              </For>
            </select>
            </Show>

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
                aria-label={props.t("live_swap_lang")}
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

            <Show when={showMore() && overlayLocked()}>
              <button
                type="button"
                class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void unlockOverlayNow()}
              >
                {props.t("live_unlock_overlay")}
              </button>
            </Show>

            <Show when={showMore()}>
              <button
                type="button"
                role="switch"
                aria-checked={ttsOn()}
                title={props.t("live_tts_hint")}
                class={`${glassClass(ttsOn() ? "mint" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={toggleTts}
              >
                {props.t("live_tts")}: {ttsOn() ? "ON" : "OFF"}
              </button>
            </Show>

            <Show when={showMore()}>
              <button
                type="button"
                class={`${glassClass("teal", { button: true, ripple: true })} g-btn`}
                onClick={async () => {
                  await toggleTauriOverlay()
                  props.onToast(props.t("toast_overlay_toggled"))
                }}
              >
                {props.t("btn_movie_overlay")}
              </button>
            </Show>

            <button
              type="button"
              class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
              aria-expanded={showMore()}
              onClick={() => setShowMore((v) => !v)}
            >
              {showMore() ? props.t("live_less") : props.t("live_more")}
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

        <Show when={listening() || showMore()}>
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
        </Show>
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
            <Show when={hasLiveMetrics()}>
              <span class="sv-metrics-pill sv-mono" title="Live translation latency & cache telemetry">
                <Show when={liveMetrics().asrMs > 0}>
                  <span>ASR {liveMetrics().asrMs}ms</span>
                </Show>
                <Show when={liveMetrics().ttftMs > 0}>
                  <span>TTFT {liveMetrics().ttftMs}ms</span>
                </Show>
                <Show when={liveMetrics().mtMs > 0}>
                  <span>MT {liveMetrics().mtMs}ms</span>
                </Show>
                <Show when={cacheHitRate() !== null}>
                  <span>Cache {cacheHitRate()}%</span>
                </Show>
              </span>
            </Show>
          </div>

          <Show when={feed().length > 0 || showMore()}>
          <div class="sv-row sv-live-toolbar" style={{ gap: "6px" }}>
            <input
              type="search"
              class="sv-input sv-input--compact"
              placeholder={props.t("live_search_ph")}
              aria-label={props.t("live_search_ph")}
              value={searchQuery()}
              onInput={(e) => setSearchQuery(e.currentTarget.value)}
            />
            <button
              type="button"
              class={`${glassClass(onlyFavorites() ? "amber" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
              title={props.t("live_favorites_only")}
              onClick={() => setOnlyFavorites((v) => !v)}
            >
              ★ {Object.values(favorites()).filter(Boolean).length || ""}
            </button>
            <button
              type="button"
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
              title={props.t("live_ai_summary_hint")}
              onClick={() => void runLiveSummary()}
            >
              {props.t("live_ai_summary")}
            </button>
            <button
              type="button"
              class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
              title={props.t("live_history_hint")}
              onClick={() => void openHistoryModal()}
            >
              {props.t("live_history")}
            </button>
            <select
              aria-label={props.t("live_export_hint")}
              class="sv-select sv-select--mini"
              value=""
              onChange={(e) => {
                const v = e.currentTarget.value as "srt" | "vtt" | "ass" | "jsonl" | "txt" | ""
                if (v) {
                  void exportLive(v)
                  e.currentTarget.value = ""
                }
              }}
            >
              <option value="">{props.t("live_export")}</option>
              <option value="srt">SRT Subtitles</option>
              <option value="ass">ASS Styled RTL (.ass)</option>
              <option value="vtt">WebVTT (.vtt)</option>
              <option value="jsonl">JSONL (.jsonl)</option>
              <option value="txt">Plain Text (.txt)</option>
            </select>
            <button
              type="button"
              class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={() => void clearFeed()}
            >
              {props.t("live_clear")}
            </button>
          </div>
          </Show>
        </div>

        <div class="sv-list sv-selectable">
          <For
            each={filteredFeed()}
            fallback={
              <Show
                when={searchQuery() || onlyFavorites()}
                fallback={
                  <div class="sv-empty-state">
                    <p class="sv-empty-state__title">{props.t("live_empty_title")}</p>
                    <ol class="sv-empty-state__steps">
                      <li>{props.t("live_empty_step1")}</li>
                      <li>{props.t("live_empty_step2")}</li>
                      <li>{props.t("live_empty_step3")}</li>
                    </ol>
                  </div>
                }
              >
                <p class="sv-muted">{props.t("live_no_match")}</p>
              </Show>
            }
          >
            {(item) => {
              const isFav = () => Boolean(favorites()[item.id])
              return (
                <article class={`${glassClass(isFav() ? "amber" : "gray", { still: true })} sv-item-card sv-cue-card`}>
                  <div class="sv-row sv-space">
                    <div class="sv-row" style={{ gap: "6px" }}>
                      <span class="sv-muted sv-mono">[{item.lang.toUpperCase()}]</span>
                      <Show when={item.partial}>
                        <span class="sv-mini-tag">{props.t("live_streaming")}</span>
                      </Show>
                    </div>
                    <div class="sv-row sv-cue-actions">
                      <button
                        type="button"
                        class={`${glassClass(isFav() ? "amber" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        title={props.t("live_bookmark")}
                        onClick={() => toggleFavorite(item.id)}
                      >
                        {isFav() ? "★" : "☆"}
                      </button>
                      <Show when={!item.partial && daemonOnline()}>
                        <select
                          aria-label={props.t("live_retranslate_hint")}
                          class="sv-select sv-select--mini"
                          value=""
                          disabled={retranslatingId() === item.id}
                          onChange={(e) => {
                            const v = e.currentTarget.value as "anime" | "daily" | "esports" | "technical" | ""
                            if (v) {
                              e.currentTarget.value = ""
                              void retranslateCue(item, v)
                            }
                          }}
                        >
                          <option value="">{props.t("live_tone")}</option>
                          <option value="daily">{props.t("tone_daily")}</option>
                          <option value="anime">{props.t("tone_anime")}</option>
                          <option value="esports">{props.t("tone_esports")}</option>
                          <option value="technical">{props.t("tone_technical")}</option>
                        </select>
                        <button
                          type="button"
                          class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                          title={props.t("live_retranslate_hint")}
                          disabled={retranslatingId() === item.id}
                          onClick={() => void retranslateCue(item)}
                        >
                          {retranslatingId() === item.id ? props.t("live_retranslating") : props.t("live_retranslate")}
                        </button>
                      </Show>
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => copy(`${item.original}\n${item.translation}`, props.t("toast_sentence"))}
                      >
                        {props.t("btn_copy")}
                      </button>
                      <button
                        type="button"
                        class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => sendToAnki(item)}
                      >
                        {props.t("live_add_anki")}
                      </button>
                    </div>
                  </div>
                  <div class="sv-muted sv-bidi" dir="auto">
                    <For each={wrapCueText(item.original, 42, 12)}>
                      {(part) => (
                        <span class="sv-cue-line">
                          <For each={splitInteractiveWords(part)}>
                            {(tok) => (
                              <Show when={tok.trim().length > 0 && /[\p{L}\p{N}]/u.test(tok)} fallback={tok}>
                                <button
                                  type="button"
                                  class="sv-word-btn"
                                  title={props.t("live_lookup_word_hint")}
                                  onClick={() => void runWordLookup(tok, item)}
                                >
                                  {tok}
                                </button>
                              </Show>
                            )}
                          </For>
                        </span>
                      )}
                    </For>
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
                    <For each={wrapCueText(item.translation, 42, 12)}>
                      {(part) => <span class="sv-cue-line">{part}</span>}
                    </For>
                  </div>
                </article>
              )
            }}
          </For>
        </div>
      </section>

      {/* INTERACTIVE WORD LOOKUP POPOVER */}
      <Show when={lookupOpen()}>
        <Portal>
          <div
            class="sv-modal-backdrop"
            role="dialog"
            aria-modal="true"
            aria-label={props.t("live_lookup_title")}
            onClick={(e) => {
              if (e.target === e.currentTarget) setLookupOpen(false)
            }}
          >
            <div class={`${glassClass("white", { still: true })} sv-picker-modal`} style={{ width: "min(480px, calc(100vw - 32px))" }}>
              <header class="sv-settings-head">
                <div>
                  <h2 class="sv-settings-head__title" style={{ "font-size": "18px" }}>
                    {lookupContext()?.word}
                  </h2>
                  <Show when={lookupEntry()?.pronunciation || lookupEntry()?.part_of_speech}>
                    <span class="sv-muted sv-mono" style={{ "font-size": "12px" }}>
                      {[lookupEntry()?.part_of_speech, lookupEntry()?.pronunciation].filter(Boolean).join(" · ")}
                    </span>
                  </Show>
                </div>
                <button type="button" class="g-dialog__close" aria-label={props.t("live_close")} onClick={() => setLookupOpen(false)}>
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                    <path d="M18 6 6 18M6 6l12 12" />
                  </svg>
                </button>
              </header>
              <div class="sv-group-card" style={{ padding: "14px", gap: "8px", display: "grid" }}>
                <Show when={lookupBusy()}>
                  <p class="sv-muted">{props.t("live_lookup_loading")}</p>
                </Show>
                <Show when={!lookupBusy() && lookupError()}>
                  <p class="sv-muted">{lookupError()}</p>
                </Show>
                <Show when={!lookupBusy() && lookupEntry()}>
                  {(entry) => (
                    <>
                      <div class="sv-bidi" dir="auto" style={{ "font-size": "16px", "font-weight": "700" }}>
                        {entry().meaning}
                      </div>
                      <Show when={entry().lemma && entry().lemma !== entry().word}>
                        <div class="sv-muted" style={{ "font-size": "12.5px" }}>
                          Base form: <strong>{entry().lemma}</strong>
                        </div>
                      </Show>
                      <Show when={entry().context_translation}>
                        <div class="sv-muted sv-bidi" dir="auto" style={{ "font-size": "13px" }}>
                          {entry().context_translation}
                        </div>
                      </Show>
                      <Show when={entry().example}>
                        <div class="sv-muted sv-bidi" dir="auto" style={{ "font-size": "12.5px", opacity: "0.8" }}>
                          “{entry().example}”
                        </div>
                      </Show>
                      <div class="sv-row" style={{ gap: "8px", "margin-top": "6px" }}>
                        <button
                          type="button"
                          class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void saveLookupToGlossary()}
                        >
                          Save to Glossary
                        </button>
                        <button
                          type="button"
                          class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void addLookupToAnki()}
                        >
                          + Anki Word Card
                        </button>
                      </div>
                    </>
                  )}
                </Show>
              </div>
            </div>
          </div>
        </Portal>
      </Show>

      {/* LIVE AI SUMMARY MODAL */}
      <Show when={summaryOpen()}>
        <Portal>
        <div
          class="sv-modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label={props.t("live_summary_title")}
          onClick={(e) => {
            if (e.target === e.currentTarget) setSummaryOpen(false)
          }}
        >
          <div class={`${glassClass("white", { still: true })} sv-picker-modal`} style={{ width: "min(620px, calc(100vw - 32px))" }}>
            <header class="sv-settings-head">
              <div>
                <h2 class="sv-settings-head__title" style={{ "font-size": "17px" }}>
                  {props.t("live_summary_title")}
                </h2>
                <p class="sv-muted">{props.t("live_summary_generated")} {effectivePipe().translation_model}</p>
              </div>
              <button type="button" class="g-dialog__close" aria-label={props.t("live_close")} onClick={() => setSummaryOpen(false)}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                  <path d="M18 6 6 18M6 6l12 12" />
                </svg>
              </button>
            </header>
            <div class="sv-picker-list sv-selectable">
              <Show when={!summaryBusy()} fallback={<p class="sv-muted">{props.t("live_summary_busy")}</p>}>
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
                {props.t("live_regenerate")}
              </button>
              <button
                type="button"
                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => copy(summaryText(), props.t("live_ai_summary"))}
              >
                {props.t("live_copy_summary")}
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
          aria-label={props.t("live_history_title")}
          onClick={(e) => {
            if (e.target === e.currentTarget) setHistoryOpen(false)
          }}
        >
          <div class={`${glassClass("white", { still: true })} sv-picker-modal`}>
            <header class="sv-settings-head">
              <div class="sv-row" style={{ gap: "10px" }}>
                <h2 class="sv-settings-head__title" style={{ "font-size": "17px" }}>
                  {props.t("live_history_title")}
                </h2>
                <input
                  type="search"
                  class="sv-input sv-input--compact"
                  placeholder={props.t("live_history_filter_ph")}
                  value={historyQuery()}
                  onInput={(e) => setHistoryQuery(e.currentTarget.value)}
                />
              </div>
              <button type="button" class="g-dialog__close" aria-label={props.t("live_close")} onClick={() => setHistoryOpen(false)}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                  <path d="M18 6 6 18M6 6l12 12" />
                </svg>
              </button>
            </header>

            <div class="sv-history-split">
              <div class="sv-group-card sv-history-list">
                <For
                  each={filteredHistorySessions()}
                  fallback={<div class="sv-list-row"><span class="sv-muted">{props.t("live_history_none")}</span></div>}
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
                          {s.mode} · {s.entry_count} {props.t("live_history_lines")} · {new Date(s.started * 1000).toLocaleString()}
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
                  fallback={<p class="sv-muted">{props.t("live_history_pick")}</p>}
                >
                  <div class="sv-row sv-space" style={{ "margin-bottom": "6px" }}>
                    <strong>Session #{selectedHistoryId()} ({selectedHistoryLines().length} {props.t("live_history_lines")})</strong>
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
                            props.onToast(props.t("toast_exported_srt"))
                          }
                        }}
                      >
                        {props.t("live_export_srt")}
                      </button>
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={async () => {
                          const exp = await daemon.exportSession(selectedHistoryId()!, "md")
                          if (exp?.content) void copy(exp.content, props.t("toast_md_transcript"))
                        }}
                      >
                        {props.t("live_copy_md")}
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
