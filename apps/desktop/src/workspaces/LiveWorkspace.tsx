import { createEffect, createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import { closeStalePartials, wrapCueText, type ComputeTier } from "@seavoice/protocol"
import type { SettingsTab } from "../components/SettingsModal.js"
import { GlassSelect, type GlassSelectOption } from "../components/GlassSelect.js"
import { formatRouteLabel, formatUsd } from "../components/providers/format.js"
import { lockBodyScroll } from "../lib/scrollLock.js"
import { registerModalLayer } from "../lib/focusTrap.js"
import { formatSpeakerLabel, parseSpeakerId, speakerColorSlot } from "../lib/speakers.js"
import {
  DEFAULT_OVERLAY_PREFS,
  daemon,
  onDaemonStreamOpen,
  setTauriOverlayClickthrough,
  subscribeDaemonEvent,
  toggleTauriOverlay,
  type AudioAppSession,
  type AudioTelemetry,
  type LiveCue,
  type PipelineConfig,
} from "../lib/daemon.js"

// Module-level snapshot so switching between Live & Compute tabs never flashes empty!
let cachedFeedSnapshot: LiveCue[] = []
let cachedListening = false
let cachedPaused = false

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
  const [listening, setListening] = createSignal(cachedListening)
  const [paused, setPaused] = createSignal(cachedPaused)
  const [toggleBusy, setToggleBusy] = createSignal(false)
  const [daemonOnline, setDaemonOnline] = createSignal(false)
  const [watchdogAlert, setWatchdogAlert] = createSignal<string | null>(null)
  const [recoverBusy, setRecoverBusy] = createSignal(false)
  let lastStateSeq = -1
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
  const savedCapMode = (): "system" | "mic" | "both" => {
    const v = localStorage.getItem("seavoice_capture_mode")
    return v === "mic" || v === "both" ? v : "system"
  }
  const [targetApp, setTargetApp] = createSignal<string>(
    savedCapMode() === "mic" ? "__mic__" : savedCapMode() === "both" ? "__both__" : "all",
  )
  const [micActive, setMicActive] = createSignal<boolean>(savedCapMode() !== "system")

  const buildLiveStartOpts = (sourceVal: string, micOverride?: boolean) => {
    const isMicOnly = sourceVal === "__mic__"
    const isBoth = sourceVal === "__both__"
    const includeLoopback = !isMicOnly
    const includeMic = micOverride !== undefined ? micOverride : isMicOnly || isBoth || micActive()
    const targetAppParam =
      sourceVal !== "all" && sourceVal !== "__mic__" && sourceVal !== "__both__" ? sourceVal : undefined
    return {
      loopback_device: localStorage.getItem("seavoice_audio_device") || "default",
      mic_device: localStorage.getItem("seavoice_mic_device") || "default",
      include_loopback: includeLoopback,
      include_mic: includeMic,
      vad_mode: localStorage.getItem("seavoice_vad_mode") || "auto",
      mode: "live",
      target_app: targetAppParam,
    }
  }
  const [summaryOpen, setSummaryOpen] = createSignal(false)
  const [summaryBusy, setSummaryBusy] = createSignal(false)
  const [summaryText, setSummaryText] = createSignal("")
  const [activeSessionId, setActiveSessionId] = createSignal<number | null>(null)
  const [sessionSpeakerIds, setSessionSpeakerIds] = createSignal<number[]>([])
  const [pendingMergeTarget, setPendingMergeTarget] = createSignal<number | null>(null)
  const [openSpeakerMenuId, setOpenSpeakerMenuId] = createSignal<number | null>(null)
  const [speakerGenders, setSpeakerGenders] = createSignal<Record<number, string>>({})
  let targetAppDirty = false

  const refreshSessionSpeakerIds = async () => {
    const sid = activeSessionId()
    if (sid == null) return
    const res = await daemon.sessionSpeakers(sid)
    if (res?.speakers) {
      setSessionSpeakerIds(res.speakers.map((s) => s.speaker_id))
    }
  }
  const [lookupOpen, setLookupOpen] = createSignal(false)
  let lookupCardRef: HTMLDivElement | undefined
  let summaryCardRef: HTMLDivElement | undefined
  createEffect(() => {
    if (!lookupOpen()) return
    onCleanup(lockBodyScroll())
    onCleanup(registerModalLayer(() => lookupCardRef, () => setLookupOpen(false)))
  })
  createEffect(() => {
    if (!summaryOpen()) return
    onCleanup(lockBodyScroll())
    onCleanup(registerModalLayer(() => summaryCardRef, () => setSummaryOpen(false)))
  })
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
    fallback_provider_id: null,
    fallback_model: null,
    target_language: "fa",
    vocabulary: "SeaVoice, Sea Glass, LM Studio, Qwen3-ASR, Parakeet, Whisper",
    glossary_pairs: [],
    worker_url: "http://127.0.0.1:8890",
    dictate_paste_on_you: false,
  })

  const [feed, setFeed] = createSignal<LiveCue[]>(cachedFeedSnapshot)
  const [retranslatingId, setRetranslatingId] = createSignal<number | null>(null)
  const [liveMetrics, setLiveMetrics] = createSignal<{
    asrMs: number
    ttftMs: number
    mtMs: number
    hits: number
    misses: number
  }>({ asrMs: 0, ttftMs: 0, mtMs: 0, hits: 0, misses: 0 })
  const [failoverPill, setFailoverPill] = createSignal<string | null>(null)
  const [todayCostUsd, setTodayCostUsd] = createSignal<number>(0)
  let failoverTimer: ReturnType<typeof setTimeout> | undefined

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
      if ((d.panic_count ?? 0) > 0 || (d.stall_count ?? 0) > 0 || d.unclean_exit_detected) {
        setWatchdogAlert(props.t("watchdog_banner"))
      } else {
        setWatchdogAlert(null)
      }
    }
    if (ov) {
      setOverlayLocked(Boolean(ov.click_through))
    }
  }

  const runQuickRecover = async (hard = false) => {
    setRecoverBusy(true)
    try {
      const r = await daemon.systemRecover(hard)
      if (r.ok && r.data?.ok) {
        setWatchdogAlert(null)
        setDaemonOnline(true)
        props.onToast(props.t("toast_resumed"))
        void refreshDiagnostics()
      }
    } finally {
      setRecoverBusy(false)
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
      const now = Date.now()
      setFeed((prev) => {
        const next = prev.map((x) =>
          x.id === item.id ? { ...x, translation: nextTr, partial: false, updated_at: now } : x,
        )
        cachedFeedSnapshot = next
        return next
      })
      props.onToast(tf("live_retranslated", { ms: String(res.data.elapsed_ms ?? 0) }))
      void refreshDiagnostics()
    } else {
      props.onToast(tf("live_retranslate_failed", { reason: res.data?.error || "unavailable" }))
    }
  }

  const effectivePipe = () => props.pipeSummary ?? pipeCfg()

  onMount(() => {
    let disposed = false
    let diagTimer: ReturnType<typeof setInterval> | undefined
    let silenceTimer: ReturnType<typeof setInterval> | undefined
    let offOpen: (() => void) | undefined
    let offTel: (() => void) | undefined
    let offSub: (() => void) | undefined
    let offProv: (() => void) | undefined
    let lastResetGen: number | null = null

    const commitFeed = (next: LiveCue[]) => {
      cachedFeedSnapshot = next
      setFeed(next)
    }

    const syncStateFromDaemon = async () => {
      const stateRes = await daemon.state()
      if (disposed) return
      if (!stateRes) {
        setDaemonOnline(false)
        return
      }
      if (!daemonOnline()) setDaemonOnline(true)
      if (stateRes.session_id !== undefined) {
        const nextSid = stateRes.session_id ?? null
        if (nextSid !== activeSessionId()) {
          setActiveSessionId(nextSid)
          setSpeakerGenders({})
          setOpenSpeakerMenuId(null)
          if (nextSid != null) {
            void daemon.sessionSpeakers(nextSid).then((sr) => {
              if (disposed || !sr?.speakers) return
              const map: Record<number, string> = {}
              for (const sp of sr.speakers) map[sp.speaker_id] = sp.gender_hint || "auto"
              setSpeakerGenders(map)
            })
          }
        }
      }
      const seq = typeof stateRes.state_seq === "number" ? stateRes.state_seq : null
      if (seq === null || seq >= lastStateSeq) {
        if (seq !== null) lastStateSeq = seq
        if (typeof stateRes.running === "boolean") {
          cachedListening = stateRes.running
          setListening(stateRes.running)
        }
        if (typeof stateRes.paused === "boolean") {
          cachedPaused = stateRes.paused
          setPaused(stateRes.paused)
          if (stateRes.paused) {
            setRmsLevel(0)
            setSpeaking(false)
          }
        }
      }
      if (stateRes.target_app && !paused() && !targetAppDirty) {
        setTargetApp(stateRes.target_app)
      }
      const serverLines = (stateRes.lines ?? []).filter((l) => !(l.id === 0 && l.lang === "clear"))
      const serverGen = typeof stateRes.reset_gen === "number" ? stateRes.reset_gen : null
      const now = Date.now()
      if (serverGen !== null && (lastResetGen === null || serverGen !== lastResetGen)) {
        lastResetGen = serverGen
        commitFeed(serverLines.slice(-120).map((l) => ({ ...l, updated_at: now })))
        return
      }
      if (serverLines.length === 0) {
        if (feed().length > 0) commitFeed([])
        return
      }
      setFeed((prev) => {
        const prevMap = new Map(prev.map((l) => [l.id, l]))
        const sliced = serverLines.slice(-120)
        let changed = prev.length !== sliced.length
        const merged = sliced.map((srv) => {
          const cur = prevMap.get(srv.id)
          if (!cur) {
            changed = true
            return { ...srv, updated_at: now }
          }
          // Never let a stale server snapshot downgrade a line that already
          // streamed tokens or was closed locally by the silence timer: the
          // older server partial has an empty translation by definition.
          if (srv.partial && srv.translation === "" && cur.translation !== "") {
            return cur
          }
          if (!cur.partial && srv.partial && srv.translation === "") {
            return cur
          }
          if (
            cur.original !== srv.original ||
            cur.translation !== srv.translation ||
            cur.partial !== srv.partial ||
            cur.lang !== srv.lang ||
            cur.speaker !== srv.speaker
          ) {
            changed = true
            return { ...srv, updated_at: now }
          }
          return cur
        })
        if (changed) {
          cachedFeedSnapshot = merged
          return merged
        }
        return prev
      })
    }

    const onVisibility = () => {
      if (!document.hidden) void syncStateFromDaemon()
    }
    document.addEventListener("visibilitychange", onVisibility)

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
        }
      }
    }
    window.addEventListener("keydown", onKey)

    const onCapModeEvent = (ev: Event) => {
      const m = (ev as CustomEvent<string>).detail
      if (m === "mic") {
        setTargetApp("__mic__")
        setMicActive(true)
      } else if (m === "both") {
        setTargetApp("__both__")
        setMicActive(true)
      } else if (m === "system") {
        if (targetApp() === "__mic__" || targetApp() === "__both__") setTargetApp("all")
        setMicActive(false)
      }
    }
    window.addEventListener("seavoice-capture-mode-changed", onCapModeEvent)

    onCleanup(() => {
      disposed = true
      if (diagTimer) clearInterval(diagTimer)
      if (silenceTimer) clearInterval(silenceTimer)
      if (failoverTimer) clearTimeout(failoverTimer)
      offOpen?.()
      offTel?.()
      offSub?.()
      offProv?.()
      document.removeEventListener("visibilitychange", onVisibility)
      window.removeEventListener("keydown", onKey)
      window.removeEventListener("seavoice-capture-mode-changed", onCapModeEvent)
    })

    // Fire state + diagnostics + single multiplexed SSE IMMEDIATELY (never blocked behind audioApps/health!).
    void syncStateFromDaemon()
    void refreshDiagnostics()
    void daemon.health().then((h) => {
      if (!disposed && h?.ok) setDaemonOnline(true)
    })
    void daemon.pipelineGet().then((cfgRes) => {
      if (!disposed && cfgRes) {
        setPipeCfg(cfgRes)
        props.onPipelineChanged?.(cfgRes)
      }
    })
    void daemon.audioApps().then((appsRes) => {
      if (!disposed && appsRes?.apps) setAudioApps(appsRes.apps)
    })
    void daemon.liveStatus().then((stRes) => {
      if (!disposed && stRes) {
        if (typeof stRes.state_seq === "number" && stRes.state_seq >= lastStateSeq) {
          lastStateSeq = stRes.state_seq
        }
        cachedListening = stRes.running
        cachedPaused = Boolean(stRes.paused)
        setListening(stRes.running)
        setPaused(Boolean(stRes.paused))
        if (stRes.target_app) {
          setTargetApp(stRes.target_app)
          setMicActive(Boolean(stRes.mic_active))
        } else if (stRes.running && !stRes.loopback_active && stRes.mic_active) {
          setTargetApp("__mic__")
          setMicActive(true)
        } else if (stRes.running && stRes.loopback_active && stRes.mic_active) {
          setTargetApp("__both__")
          setMicActive(true)
        }
      }
    })
    void daemon.usageSummary({ range: "today" }).then((u) => {
      if (!disposed && u?.ok) setTodayCostUsd(u.summary.cost_usd ?? 0)
    })

    diagTimer = setInterval(() => {
      void refreshDiagnostics()
      void syncStateFromDaemon()
    }, 4000)

    silenceTimer = setInterval(() => {
      setFeed((prev) => {
        if (prev.length === 0) return prev
        // Preserve object references so Solid <For> never destroys/remounts
        // translated cue cards (Retranslate / Tone controls) every second.
        const hasMissingTs = prev.some((l) => l.updated_at === undefined)
        const base: Array<LiveCue & { updated_at: number }> = hasMissingTs
          ? prev.map((l) => ({ ...l, updated_at: l.updated_at ?? 0 }))
          : (prev as Array<LiveCue & { updated_at: number }>)
        const next = closeStalePartials(base, Date.now())
        if (next === base && !hasMissingTs) return prev
        cachedFeedSnapshot = next
        return next
      })
    }, 1000)

    offTel = subscribeDaemonEvent("telemetry", (raw) => {
      let tel: AudioTelemetry
      try {
        tel = JSON.parse(raw) as AudioTelemetry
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
    })

    offOpen = onDaemonStreamOpen(() => {
      void syncStateFromDaemon()
    })

    offSub = subscribeDaemonEvent("subtitle", (raw) => {
      let parsed: LiveCue
      try {
        parsed = JSON.parse(raw) as LiveCue
      } catch {
        return
      }
      const line = { ...parsed, updated_at: Date.now() }
      if (line.id === 0 && line.lang === "clear") {
        commitFeed([])
        return
      }
      setFeed((prev) => {
        const idx = prev.findIndex((x) => x.id === line.id)
        if (idx >= 0) {
          const next = prev.map((item, i) => (i === idx ? line : item))
          cachedFeedSnapshot = next
          return next
        }
        // Collapse an adjacent older empty partial card with identical normalized
        // text (ASR backtrack duplicate) without touching finalized rows.
        const normText = (s: string) => s.replace(/[\s\p{P}\p{S}]+/gu, "").toLowerCase()
        const normIn = normText(line.original)
        const base = prev.slice()
        const last = base[base.length - 1]
        if (
          last &&
          last.id !== line.id &&
          last.partial &&
          last.translation === "" &&
          normIn.length >= 4 &&
          normText(last.original) === normIn
        ) {
          base.pop()
        }
        // Insert in utterance-id order if a previously collapsed/older line arrives late.
        let insertAt = base.length
        while (insertAt > 0 && base[insertAt - 1].id > line.id) {
          insertAt--
        }
        base.splice(insertAt, 0, line)
        const next = base.slice(-120)
        cachedFeedSnapshot = next
        return next
      })
    })

    offProv = subscribeDaemonEvent("provider", (raw) => {
      try {
        const payload = JSON.parse(raw) as Record<string, unknown>
        if (!payload || typeof payload !== "object") return
        // Backend events are flat objects: { type: <kind>, ts, ...payloadFields }.
        // Keep a small tolerance for legacy nested { kind, data } / { type, data } payloads.
        const nested =
          payload.data && typeof payload.data === "object" && !Array.isArray(payload.data)
            ? (payload.data as Record<string, unknown>)
            : undefined
        const kind = String(payload.type ?? payload.kind ?? "")
        const field = (key: string): unknown =>
          payload[key] !== undefined ? payload[key] : nested?.[key]

        if (kind === "route.promoted" || kind === "promoted") {
          const route = `${String(field("to_provider") ?? "fallback")}/${String(field("to_model") ?? "")}`
          const msg = tf("pill_promoted", { route })
          setFailoverPill(msg)
          props.onToast(msg)
          if (failoverTimer) clearTimeout(failoverTimer)
          failoverTimer = setTimeout(() => setFailoverPill(null), 10000)
          // Header engine label + metrics must reflect the swapped config now.
          void daemon.pipelineGet().then((cfgRes) => {
            if (!disposed && cfgRes) {
              setPipeCfg(cfgRes)
              props.onPipelineChanged?.(cfgRes)
            }
          })
          void refreshDiagnostics()
        } else if (kind === "route.failover" || kind === "failover") {
          if (field("rotating_account") === true && field("to") === undefined) {
            const pid = field("provider_id")
            const reason = field("reason")
            setFailoverPill(
              pid
                ? `Account failover (${String(pid)}${reason ? `: ${String(reason)}` : ""})`
                : "Account failover",
            )
          } else if (field("temporary") === true) {
            const to = String(field("to") ?? "fallback")
            const streakVal = String(field("fail_streak") ?? "?")
            const thrRaw = Number(field("threshold") ?? 0)
            setFailoverPill(
              thrRaw > 0
                ? tf("pill_temp_failover", { n: streakVal, t: String(thrRaw), to })
                : tf("pill_temp_failover_plain", { n: streakVal, to }),
            )
          } else {
            setFailoverPill(tf("pill_failover", { to: String(field("to") ?? "fallback") }))
          }
          if (failoverTimer) clearTimeout(failoverTimer)
          failoverTimer = setTimeout(() => setFailoverPill(null), 6000)
        } else if (kind === "route.config_switched") {
          const route = `${String(field("provider_id") ?? "")}/${String(field("model") ?? "")}`
          if (route !== "/") {
            const msg = tf("pill_config_switched", { route })
            setFailoverPill(msg)
            props.onToast(msg)
            if (failoverTimer) clearTimeout(failoverTimer)
            failoverTimer = setTimeout(() => setFailoverPill(null), 6000)
          }
          void daemon.pipelineGet().then((cfgRes) => {
            if (!disposed && cfgRes) {
              setPipeCfg(cfgRes)
              props.onPipelineChanged?.(cfgRes)
            }
          })
          void refreshDiagnostics()
        } else if (kind === "budget.warning" || kind === "budget.exceeded") {
          const exceeded = kind === "budget.exceeded" || field("exceeded") === true
          setFailoverPill(exceeded ? "Budget cap reached" : "Budget warning (80%+ spent)")
          if (failoverTimer) clearTimeout(failoverTimer)
          failoverTimer = setTimeout(() => setFailoverPill(null), 8000)
        } else if (kind === "rate_limit" || kind === "route.rate_limit") {
          const pid = field("provider_id")
          setFailoverPill(pid ? `Rate limited (${String(pid)})` : "Rate limited — retrying")
          if (failoverTimer) clearTimeout(failoverTimer)
          failoverTimer = setTimeout(() => setFailoverPill(null), 6000)
        } else if (kind === "usage.updated") {
          void daemon.usageSummary({ range: "today" }).then((u) => {
            if (!disposed && u?.ok) setTodayCostUsd(u.summary.cost_usd ?? 0)
          })
        }
      } catch {
        /* ignore malformed event */
      }
    })
  })

  // Instant Start / Pause / Resume (keeps session, target app, device & loaded models warm!).
  const toggleCapture = async () => {
    if (toggleBusy()) return
    if (!daemonOnline()) {
      setListening(false)
      setPaused(false)
      props.onToast("Daemon offline — start the SeaVoice engine to listen live.")
      return
    }
    setToggleBusy(true)
    try {
      if (listening() && !paused()) {
        // Optimistic instant UI pause (<1ms perceived response!)
        setPaused(true)
        setRmsLevel(0)
        setSpeaking(false)
        setFeed((prev) => prev.map((l) => (l.partial ? { ...l, partial: false } : l)))
        const res = await daemon.livePause()
        if (res.data?.state_seq !== undefined) lastStateSeq = Math.max(lastStateSeq, res.data.state_seq)
        setListening(Boolean(res.data?.running ?? true))
        setPaused(Boolean(res.data?.paused ?? true))
        props.onToast(props.t("toast_paused"))
      } else if (listening() && paused()) {
        // Instant resume on warm stream (<1ms!)
        setPaused(false)
        const res = await daemon.liveResume()
        if (res.data?.state_seq !== undefined) lastStateSeq = Math.max(lastStateSeq, res.data.state_seq)
        setListening(Boolean(res.data?.running ?? true))
        setPaused(Boolean(res.data?.paused ?? false))
        props.onToast(props.t("toast_resumed"))
      } else {
        const appVal = targetApp()
        const opts = buildLiveStartOpts(appVal)
        const res = await daemon.liveStart(opts)
        if (res.data?.state_seq !== undefined) lastStateSeq = Math.max(lastStateSeq, res.data.state_seq)
        setListening(Boolean(res.data?.running))
        setPaused(Boolean(res.data?.paused))
        if (res.data?.running) {
          const warnTail =
            res.data.warnings && res.data.warnings.length > 0 ? ` (${res.data.warnings[0]})` : ""
          const msg =
            appVal === "__mic__"
              ? props.t("toast_listening_mic")
              : appVal === "__both__"
                ? props.t("toast_listening_both")
                : appVal !== "all"
                  ? tf("toast_listening_app", { app: appVal })
                  : props.t("toast_listening_all")
          props.onToast(`${msg}${warnTail}`)
        } else {
          props.onToast(
            tf("toast_capture_failed", {
              reason: (res.data?.warnings ?? [props.t("toast_no_audio_device")]).join(", "),
            }),
          )
        }
      }
    } finally {
      setToggleBusy(false)
    }
  }

  // Explicit End Session (closes capture & saves transcript bundle while keeping loaded models warm).
  const endSession = async () => {
    if (toggleBusy()) return
    setToggleBusy(true)
    try {
      setListening(false)
      setPaused(false)
      setRmsLevel(0)
      setSpeaking(false)
      setFeed((prev) => prev.map((l) => (l.partial ? { ...l, partial: false } : l)))
      const stopRes = await daemon.liveStop()
      if (stopRes.data?.state_seq !== undefined) lastStateSeq = Math.max(lastStateSeq, stopRes.data.state_seq)
      props.onToast(props.t(stopRes.data?.transcript_saved ? "toast_stopped_saved" : "toast_stopped"))
    } finally {
      setToggleBusy(false)
    }
  }

  const audioSourceOptions = (): GlassSelectOption[] => [
    { value: "all", label: props.t("live_all_system_audio"), dot: "ready" },
    { value: "__mic__", label: props.t("live_mic_only"), dot: "live" },
    { value: "__both__", label: props.t("live_system_and_mic"), dot: "live" },
    ...audioApps().map((a) => ({
      value: a.process_name,
      label: a.display_name,
      hint: a.process_name,
      dot: (a.is_active ? "live" : "idle") as "live" | "idle",
    })),
  ]

  const sourceLangOptions = (): GlassSelectOption[] => [
    { value: "auto", label: props.t("lang_auto") },
    { value: "zh", label: "中文 (Chinese)" },
    { value: "en", label: "English" },
    { value: "ja", label: "日本語" },
    { value: "fa", label: "فارسی" },
    { value: "ko", label: "한국어" },
    { value: "de", label: "Deutsch" },
    { value: "fr", label: "Français" },
    { value: "es", label: "Español" },
    { value: "ar", label: "العربية" },
    { value: "ru", label: "Русский" },
  ]

  const targetLangOptions = (): GlassSelectOption[] => sourceLangOptions().filter((o) => o.value !== "auto")

  const exportOptions = (): GlassSelectOption[] => [
    { value: "srt", label: props.t("live_export_srt_opt") },
    { value: "ass", label: props.t("live_export_ass_opt") },
    { value: "vtt", label: props.t("live_export_vtt_opt") },
    { value: "jsonl", label: props.t("live_export_jsonl_opt") },
    { value: "txt", label: props.t("live_export_txt_opt") },
  ]

  const toneOptions = (): GlassSelectOption[] => [
    { value: "daily", label: props.t("tone_daily") },
    { value: "anime", label: props.t("tone_anime") },
    { value: "esports", label: props.t("tone_esports") },
    { value: "technical", label: props.t("tone_technical") },
  ]

  const updateLanguages = async (patch: { asr_language?: string; target_language?: string }) => {
    const prev = effectivePipe()
    const next = { ...prev, ...patch }
    if (!daemonOnline()) {
      props.onToast("Daemon offline — language change was not saved.")
      return
    }
    setPipeCfg(next)
    props.onPipelineChanged?.(next)
    const r = await daemon.pipelineSet(next)
    if (!r.ok || r.data?.ok === false) {
      setPipeCfg(prev)
      props.onPipelineChanged?.(prev)
      props.onToast(r.data?.error ?? "Failed to save language change.")
      return
    }
    const applied = r.data?.config ?? next
    setPipeCfg(applied)
    props.onPipelineChanged?.(applied)
    const src = (applied.asr_language || "auto").toUpperCase()
    const tgt = (applied.target_language || "en").toUpperCase()
    props.onToast(tf("toast_translation_pair", { src, tgt }))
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
      setLookupError(res.data?.error || props.t("lookup_unavailable"))
    }
  }

  const saveLookupToGlossary = async () => {
    const entry = lookupEntry()
    if (!entry || !entry.meaning) return
    if (!daemonOnline()) {
      props.onToast("Daemon offline — glossary entry was not saved.")
      return
    }
    const cur = effectivePipe()
    const nextPairs = [...(cur.glossary_pairs ?? [])]
    if (!nextPairs.some((p) => p.source.toLowerCase() === entry.word.toLowerCase())) {
      nextPairs.push({ source: entry.word.slice(0, 120), target: entry.meaning.slice(0, 120) })
    }
    const nextCfg: PipelineConfig = { ...cur, glossary_pairs: nextPairs.slice(0, 100) }
    const res = await daemon.pipelineSet(nextCfg)
    if (!res.ok || res.data?.ok === false) {
      props.onToast(res.data?.error ?? "Failed to save glossary entry.")
      return
    }
    const applied = res.data?.config ?? nextCfg
    setPipeCfg(applied)
    props.onPipelineChanged?.(applied)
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
      props.onToast(tf("toast_copied", { label }))
    } catch {
      props.onToast("Clipboard permission denied — copy failed.")
    }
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
    if (daemonOnline()) {
      await daemon.liveClear()
    }
    props.onToast(props.t("toast_cleared"))
  }

  const exportLive = async (fmt: "srt" | "vtt" | "ass" | "jsonl" | "txt") => {
    if (!daemonOnline()) {
      props.onToast("Export failed: local daemon is offline.")
      return
    }
    const res = await daemon.liveExport(fmt)
    const content = res?.content ?? ""
    if (!content) {
      props.onToast(`Export failed: daemon returned no .${fmt.toUpperCase()} content.`)
      return
    }
    const mime =
      fmt === "jsonl"
        ? "application/x-ndjson;charset=utf-8"
        : fmt === "vtt"
          ? "text/vtt;charset=utf-8"
          : "text/plain;charset=utf-8"
    const blob = new Blob([content], { type: mime })
    const url = URL.createObjectURL(blob)
    const a = document.createElement("a")
    a.href = url
    a.download = `seavoice-live-${new Date().toISOString().slice(0, 19).replace(/[:T]/g, "-")}.${fmt}`
    a.click()
    URL.revokeObjectURL(url)
    props.onToast(tf("toast_exported", { fmt: fmt.toUpperCase() }))
  }

  const filteredFeed = createMemo(() => {
    const q = searchQuery().trim().toLowerCase()
    const favOnly = onlyFavorites()
    const favs = favorites()
    // Newest translation appears FIRST at the top in the main app;
    // underlying `feed()` stays chronological for exports.
    return feed()
      .filter((item) => {
        if (favOnly && !favs[item.id]) return false
        if (!q) return true
        return item.original.toLowerCase().includes(q) || item.translation.toLowerCase().includes(q)
      })
      .reverse()
  })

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

      {/* Watchdog Recovery Banner (shown only on crash/stall recovery or daemon disconnect) */}
      <Show when={watchdogAlert()}>
        {(msg) => (
          <section class={`${glassClass("amber")} sv-panel sv-panel--slim`}>
            <div class="sv-panel__head">
              <p class="sv-muted" style={{ margin: 0, "font-weight": "650", flex: "1", "min-width": "200px" }}>
                {msg()}
              </p>
              <div class="sv-row" style={{ gap: "8px" }}>
                <button
                  type="button"
                  disabled={recoverBusy()}
                  class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => void runQuickRecover(false)}
                >
                  {props.t("watchdog_recover")}
                </button>
                <button
                  type="button"
                  disabled={recoverBusy()}
                  class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => void runQuickRecover(true)}
                >
                  {props.t("watchdog_hard_recover")}
                </button>
                <button
                  type="button"
                  class="sv-banner-close"
                  aria-label={props.t("live_dismiss")}
                  onClick={() => setWatchdogAlert(null)}
                >
                  ×
                </button>
              </div>
            </div>
          </section>
        )}
      </Show>

      {/* Calm, focused Hero Bar: Audio Source + Languages + Pause/Resume + End Session */}
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <div class="sv-row" style={{ gap: "8px" }}>
              <span
                class={`sv-status-dot ${
                  listening() && paused()
                    ? "is-paused"
                    : listening()
                      ? "is-live"
                      : daemonOnline()
                        ? "is-ready"
                        : ""
                }`}
              />
              <h2 class="sv-panel__title">{props.t("ws_live")}</h2>
            </div>
            <p class="sv-muted">{props.t("live_quiet_desc")}</p>
          </div>

          <div class="sv-row sv-live-hero-actions">
            {/* Polished Sea Glass Audio Source Picker (always crisp & accessible) */}
            <GlassSelect
              ariaLabel={props.t("live_target_app")}
              title={props.t("live_target_app_hint")}
              size="pill"
              leadingIcon="audio"
              maxWidth="195px"
              minMenuWidth={240}
              value={targetApp()}
              options={audioSourceOptions()}
              searchPlaceholder={props.t("live_search_options")}
              emptyLabel={props.t("live_no_options")}
              onOpen={() => void refreshAudioApps()}
              onChange={(val) => {
                const prevVal = targetApp()
                targetAppDirty = true
                setTargetApp(val)
                let nextMic = micActive()
                if (val === "__mic__") {
                  nextMic = true
                  setMicActive(true)
                  localStorage.setItem("seavoice_capture_mode", "mic")
                } else if (val === "__both__") {
                  nextMic = true
                  setMicActive(true)
                  localStorage.setItem("seavoice_capture_mode", "both")
                } else if (val === "all") {
                  nextMic = false
                  setMicActive(false)
                  localStorage.setItem("seavoice_capture_mode", "system")
                } else if (prevVal === "__mic__") {
                  nextMic = false
                  setMicActive(false)
                  localStorage.setItem("seavoice_capture_mode", "system")
                }
                if (listening() && daemonOnline()) {
                  void daemon.liveStart(buildLiveStartOpts(val, nextMic)).then((r) => {
                    if (r.ok && r.data?.running) {
                      targetAppDirty = false
                      const msg =
                        val === "__mic__"
                          ? props.t("toast_listening_mic")
                          : val === "__both__"
                            ? props.t("toast_listening_both")
                            : val !== "all"
                              ? tf("toast_listening_app", { app: val })
                              : props.t("toast_listening_all")
                      props.onToast(msg)
                    } else {
                      props.onToast(
                        tf("toast_capture_failed", {
                          reason: (r.data?.warnings ?? ["audio switch failed"]).join(", "),
                        }),
                      )
                    }
                  })
                }
              }}
            />

            {/* Quick Microphone Toggle Pill (works alongside All System Audio or any App!) */}
            <button
              type="button"
              aria-pressed={micActive()}
              title={props.t("live_mic_toggle_hint")}
              class={`${glassClass(micActive() ? "mint" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={() => {
                const nextMic = !micActive()
                setMicActive(nextMic)
                if (targetApp() === "__mic__" && !nextMic) {
                  setTargetApp("all")
                  localStorage.setItem("seavoice_capture_mode", "system")
                } else if (targetApp() === "all" && nextMic) {
                  setTargetApp("__both__")
                  localStorage.setItem("seavoice_capture_mode", "both")
                } else if (targetApp() === "__both__" && !nextMic) {
                  setTargetApp("all")
                  localStorage.setItem("seavoice_capture_mode", "system")
                } else {
                  localStorage.setItem("seavoice_capture_mode", nextMic ? "both" : "system")
                }
                if (listening() && daemonOnline()) {
                  void daemon.liveStart(buildLiveStartOpts(targetApp(), nextMic)).then((r) => {
                    if (r.ok && r.data?.running) {
                      props.onToast(nextMic ? props.t("toast_mic_on") : props.t("toast_mic_off"))
                    } else {
                      props.onToast(
                        tf("toast_capture_failed", {
                          reason: (r.data?.warnings ?? ["microphone unavailable"]).join(", "),
                        }),
                      )
                    }
                  })
                }
              }}
            >
              {micActive() ? `● ${props.t("live_mic_btn")}` : props.t("live_mic_btn")}
            </button>

            {/* Source → Target Language Pair Pill */}
            <div class="sv-lang-pair" role="group" aria-label={props.t("live_lang_pair")}>
              <GlassSelect
                ariaLabel={props.t("live_source_lang")}
                title={props.t("live_source_lang")}
                size="sm"
                minMenuWidth={190}
                value={effectivePipe().asr_language || "auto"}
                options={sourceLangOptions()}
                searchPlaceholder={props.t("live_search_options")}
                emptyLabel={props.t("live_no_options")}
                onChange={(val) => void updateLanguages({ asr_language: val })}
              />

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

              <GlassSelect
                ariaLabel={props.t("live_target_lang")}
                title={props.t("live_target_lang")}
                size="sm"
                minMenuWidth={190}
                align="end"
                value={effectivePipe().target_language || "en"}
                options={targetLangOptions()}
                searchPlaceholder={props.t("live_search_options")}
                emptyLabel={props.t("live_no_options")}
                onChange={(val) => void updateLanguages({ target_language: val })}
              />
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
                class={`${glassClass("teal", { button: true, ripple: true })} g-btn`}
                onClick={async () => {
                  try {
                    const ok = await toggleTauriOverlay()
                    props.onToast(ok ? props.t("toast_overlay_toggled") : "Failed to toggle overlay window.")
                  } catch {
                    props.onToast("Failed to toggle overlay window.")
                  }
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
              disabled={toggleBusy()}
              class={`${glassClass(listening() && !paused() ? "amber" : "mint", { button: true, ripple: true })} g-btn`}
              onClick={toggleCapture}
            >
              {!listening()
                ? props.t("btn_start_live")
                : paused()
                  ? props.t("btn_resume_live")
                  : props.t("btn_pause_live")}
            </button>

            <Show when={listening()}>
              <button
                type="button"
                disabled={toggleBusy()}
                class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void endSession()}
              >
                {props.t("btn_end_session")}
              </button>
            </Show>
          </div>
        </div>

        <Show when={listening() || showMore()}>
        <div class="sv-audio-strip">
          <div class="sv-meter sv-meter--slim sv-meter--peak">
            <div class="sv-meter__fill" style={{ width: `${Math.max(rmsLevel(), dbfsPercent())}%` }} />
            <Show when={listening() && !paused() && peakPercent() > 4}>
              <div class="sv-meter__peak" style={{ "inset-inline-start": `${peakPercent()}%` }} />
            </Show>
          </div>
          <span class="sv-muted sv-mono" style={{ "white-space": "nowrap", "font-size": "11.5px" }}>
            {listening() && !paused() ? `${dbfs()} dBFS · ` : ""}
            {paused()
              ? props.t("live_state_paused")
              : speaking()
                ? props.t("live_state_speech")
                : listening()
                  ? props.t("live_state_listening")
                  : props.t("live_state_idle")}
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
              onClick={() =>
                props.onOpenHub
                  ? props.onOpenHub(effectivePipe().translation_tier === "cloud-api" ? "cloud-api" : "local")
                  : props.onOpenSettings?.("pipeline")
              }
              title={props.t("ws_hub")}
            >
              {props.t("live_active_engine")}: {formatRouteLabel(effectivePipe().translation_provider_id, effectivePipe().translation_model, effectivePipe().translation_variant)}
              {todayCostUsd() > 0 ? ` · ${formatUsd(todayCostUsd())}` : ""}
            </button>
            <Show when={failoverPill()}>
              {(msg) => (
                <span class="sv-failover-pill" role="status" aria-live="polite">
                  {msg()}
                </span>
              )}
            </Show>
            <button
              type="button"
              class={`${glassClass("gray", { button: true, ripple: true })} sv-badge sv-badge--btn`}
              onClick={() => props.onOpenSettings?.("fallback")}
              title={props.t("fb_page_desc")}
            >
              {props.t("fb_view_chain")}
              {(effectivePipe().fallback_chain?.length ?? 0) > 0 ? ` (${effectivePipe().fallback_chain!.length})` : ""}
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
              onClick={() => props.onOpenSettings?.("sessions")}
            >
              {props.t("live_history")}
            </button>
            <GlassSelect
              ariaLabel={props.t("live_export_hint")}
              placeholder={props.t("live_export")}
              leadingIcon="export"
              size="sm"
              resetAfterSelect
              align="end"
              minMenuWidth={200}
              value=""
              options={exportOptions()}
              onChange={(v) => {
                if (v) void exportLive(v as "srt" | "vtt" | "ass" | "jsonl" | "txt")
              }}
            />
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
              const sid = () => parseSpeakerId(item.speaker)
              const isYou = () => item.speaker === "you"
              const spkSlot = () => speakerColorSlot(sid())
              const otherSpeakers = () => {
                const cur = sid()
                const ids = new Set<number>()
                for (const s of sessionSpeakerIds()) {
                  if (s !== cur) ids.add(s)
                }
                for (const c of feed()) {
                  const s = parseSpeakerId(c.speaker)
                  if (s != null && s !== cur) ids.add(s)
                }
                return Array.from(ids).sort((a, b) => a - b)
              }
              const updateSpkGender = async (targetSid: number, g: "auto" | "female" | "male") => {
                const sessId = activeSessionId()
                if (sessId == null) {
                  props.onToast("No active session — speaker hint was not saved.")
                  return
                }
                const r = await daemon.updateSessionSpeaker(sessId, targetSid, { gender_hint: g })
                if (r.ok && r.data?.ok !== false) {
                  setSpeakerGenders((prev) => ({ ...prev, [targetSid]: g }))
                  setOpenSpeakerMenuId(null)
                  props.onToast(`${props.t("spk_prefix")} ${targetSid} → ${g}`)
                } else {
                  props.onToast(r.data?.error ?? "Failed to update speaker pronoun hint.")
                }
              }
              const mergeInto = async (fromSid: number, intoSid: number) => {
                const sessId = activeSessionId()
                if (sessId == null || fromSid === intoSid) {
                  props.onToast("No active session — speakers were not merged.")
                  return
                }
                const r = await daemon.mergeSessionSpeakers(sessId, fromSid, intoSid)
                if (r.ok && r.data?.ok !== false) {
                  const next = feed().map((c) =>
                    parseSpeakerId(c.speaker) === fromSid ? { ...c, speaker: `spk:${intoSid}` } : c,
                  )
                  cachedFeedSnapshot = next
                  setFeed(next)
                  setOpenSpeakerMenuId(null)
                  setPendingMergeTarget(null)
                  void refreshSessionSpeakerIds()
                  props.onToast(`${props.t("spk_merged")} ${fromSid} → ${intoSid}`)
                } else {
                  props.onToast(r.data?.error ?? "Failed to merge speakers.")
                }
              }
              return (
                <article
                  class={`${glassClass(isFav() ? "amber" : "gray", { still: true })} sv-item-card sv-cue-card`}
                  style={
                    sid() != null
                      ? { "border-inline-start": `3px solid ${spkSlot().accentVar}` }
                      : undefined
                  }
                >
                  <div class="sv-row sv-space">
                    <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                      <Show when={isYou()}>
                        <span class="sv-mini-tag is-blue">{formatSpeakerLabel("you", props.t)}</span>
                      </Show>
                      <Show when={sid() != null}>
                        <button
                          type="button"
                          class={`sv-mini-tag`}
                          style={{
                            cursor: "pointer",
                            "border-inline-start": `3px solid ${spkSlot().accentVar}`,
                          }}
                          title={props.t("spk_merge")}
                          onClick={() => {
                            const nextOpen = openSpeakerMenuId() === item.id ? null : item.id
                            setOpenSpeakerMenuId(nextOpen)
                            setPendingMergeTarget(null)
                            if (nextOpen != null) void refreshSessionSpeakerIds()
                          }}
                        >
                          {props.t("spk_prefix")} {sid()}
                        </button>
                      </Show>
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
                        <GlassSelect
                          ariaLabel={props.t("live_retranslate_hint")}
                          placeholder={props.t("live_tone")}
                          leadingIcon="tone"
                          size="sm"
                          resetAfterSelect
                          align="end"
                          minMenuWidth={155}
                          disabled={retranslatingId() === item.id}
                          value=""
                          options={toneOptions()}
                          onChange={(v) => {
                            if (v) void retranslateCue(item, v as "anime" | "daily" | "esports" | "technical")
                          }}
                        />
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
                  <Show when={sid() != null && openSpeakerMenuId() === item.id}>
                    <div
                      class="sv-row"
                      style={{
                        gap: "6px",
                        "flex-wrap": "wrap",
                        padding: "6px 8px",
                        "border-radius": "10px",
                        background: "var(--sg-surface-soft, rgba(127,127,127,0.08))",
                      }}
                    >
                      {(["auto", "female", "male"] as const).map((g) => (
                        <button
                          type="button"
                          class={`${glassClass((speakerGenders()[sid()!] || "auto") === g ? "mint" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void updateSpkGender(sid()!, g)}
                        >
                          {g === "auto"
                            ? props.t("spk_gender_auto")
                            : g === "female"
                              ? props.t("spk_gender_female")
                              : props.t("spk_gender_male")}
                        </button>
                      ))}
                      <For each={otherSpeakers()}>
                        {(targetSid) => (
                          <Show
                            when={pendingMergeTarget() === targetSid}
                            fallback={
                              <button
                                type="button"
                                class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                                onClick={() => setPendingMergeTarget(targetSid)}
                              >
                                {props.t("spk_merge")} → {targetSid}
                              </button>
                            }
                          >
                            <button
                              type="button"
                              class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                              onClick={() => void mergeInto(sid()!, targetSid)}
                            >
                              Confirm {sid()} → {targetSid}
                            </button>
                            <button
                              type="button"
                              class="sv-link-btn"
                              onClick={() => setPendingMergeTarget(null)}
                            >
                              {props.t("hub_cancel")}
                            </button>
                          </Show>
                        )}
                      </For>
                    </div>
                  </Show>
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
            <div ref={lookupCardRef} class={`${glassClass("white", { still: true })} sv-picker-modal`} style={{ width: "min(480px, calc(100vw - 32px))" }}>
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
              <div class="sv-group-card sv-lookup-card" style={{ padding: "14px", gap: "8px", display: "grid" }}>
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
                          {props.t("lookup_base_form")}: <strong>{entry().lemma}</strong>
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
                          {props.t("lookup_save_glossary")}
                        </button>
                        <button
                          type="button"
                          class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void addLookupToAnki()}
                        >
                          {props.t("lookup_add_anki_word")}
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
          <div ref={summaryCardRef} class={`${glassClass("white", { still: true })} sv-picker-modal`} style={{ width: "min(620px, calc(100vw - 32px))" }}>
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
                disabled={summaryBusy()}
                class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void runLiveSummary()}
              >
                {summaryBusy() ? props.t("live_summary_busy") : props.t("live_regenerate")}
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
    </div>
  )
}
