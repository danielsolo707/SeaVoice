import "@seavoice/sea-glass-kit/sea-glass.css"
import "@seavoice/sea-glass-kit/sea-glass-components.css"
import "@seavoice/sea-glass-kit/rtl.css"
import "./styles/app.css"

import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { render } from "solid-js/web"
import {
  applyMode,
  applyTheme,
  initSeaGlassRuntime,
  restoreSavedTheme,
  type ModeId,
  type ThemeId,
} from "@seavoice/sea-glass-kit"
import { closeStalePartials, pruneExpiredCues, wrapCueText } from "@seavoice/protocol"
import { parseSpeakerId, speakerColorSlot } from "./lib/speakers.js"
import { STRINGS, isRtl, type LangCode } from "./i18n/index.js"
import {
  DEFAULT_OVERLAY_PREFS,
  daemon,
  getTauriOverlayBounds,
  onDaemonStreamOpen,
  setTauriOverlayBounds,
  setTauriOverlayClickthrough,
  setTauriOverlayGeometry,
  setTauriOverlayVisible,
  subscribeDaemonEvent,
  type OverlayPrefs,
} from "./lib/daemon.js"

type ResizeDir = "n" | "s" | "e" | "w" | "ne" | "nw" | "se" | "sw"
const STREAM_HISTORY_CAP = 30
const CINEMA_HISTORY_CAP = 6

interface LiveLine {
  id: number
  speaker?: string
  original: string
  translation: string
  lang: string
  partial?: boolean
  /** Client-side last-upsert time; drives silence-close and Cinema display cap. */
  updated_at: number
}

function FloatingOverlay() {
  const initLangSaved = typeof localStorage !== "undefined" ? localStorage.getItem("seavoice_ui_lang") : null
  const initOvLang: LangCode =
    initLangSaved === "en" || initLangSaved === "fa" || initLangSaved === "zh" ? initLangSaved : "en"
  const [uiLang, setUiLang] = createSignal<LangCode>(initOvLang)
  const ot = (key: string, fallback: string) => STRINGS[uiLang()][key] ?? STRINGS.en[key] ?? fallback
  if (typeof document !== "undefined") {
    document.documentElement.lang = initOvLang
    document.documentElement.dir = isRtl(initOvLang) ? "rtl" : "ltr"
  }
  const [prefs, setPrefs] = createSignal<OverlayPrefs>({ ...DEFAULT_OVERLAY_PREFS })
  const [hovered, setHovered] = createSignal(false)
  const [editMode, setEditMode] = createSignal(false)
  const barInteractive = () => hovered() || editMode() || prefs().overlay_style === "stream"
  const [silentHidden, setSilentHidden] = createSignal(false)
  const [listening, setListening] = createSignal(false)
  const [paused, setPaused] = createSignal(false)
  let lastStateSeq = -1
  const [lines, setLines] = createSignal<LiveLine[]>([])
  const [noticePill, setNoticePill] = createSignal<string | null>(null)
  let noticeTimer: ReturnType<typeof setTimeout> | null = null

  let streamEl: HTMLDivElement | undefined
  let pinnedToBottom = true
  let prefMutSeq = 0
  let lastResetGen: number | null = null
  let lastTheme: ThemeId | null = null
  let lastMode: ModeId | null = null
  let autoHideTimer: ReturnType<typeof setTimeout> | null = null

  const scrollStreamToBottomIfPinned = () => {
    if (!streamEl || !pinnedToBottom) return
    requestAnimationFrame(() => {
      if (streamEl) streamEl.scrollTop = streamEl.scrollHeight
    })
  }

  const resetAutoHide = () => {
    setSilentHidden(false)
    if (autoHideTimer) {
      clearTimeout(autoHideTimer)
      autoHideTimer = null
    }
    const sec = prefs().auto_hide_sec
    if (sec > 0 && prefs().overlay_style === "cinema" && !hovered() && !editMode()) {
      autoHideTimer = setTimeout(() => {
        if (!hovered() && !editMode()) setSilentHidden(true)
      }, sec * 1000)
    }
  }

  createEffect(() => {
    // Re-evaluate auto-hide when hover/edit/prefs change
    const _h = hovered()
    const _e = editMode()
    const _s = prefs().auto_hide_sec
    const _st = prefs().overlay_style
    if (_h || _e || _s === 0 || _st === "stream") {
      setSilentHidden(false)
      if (autoHideTimer) {
        clearTimeout(autoHideTimer)
        autoHideTimer = null
      }
    } else {
      resetAutoHide()
    }
  })

  const applyThemeIfChanged = (nextTheme?: string, nextMode?: string) => {
    if ((nextTheme === "sea" || nextTheme === "dune" || nextTheme === "mineral") && nextTheme !== lastTheme) {
      lastTheme = nextTheme
      applyTheme(nextTheme as ThemeId)
    }
    if ((nextMode === "day" || nextMode === "dusk") && nextMode !== lastMode) {
      lastMode = nextMode
      applyMode(nextMode as ModeId)
    }
  }

  const updatePrefs = async (patch: Partial<OverlayPrefs>) => {
    const seq = ++prefMutSeq
    const next = { ...prefs(), ...patch }
    setPrefs(next)
    applyThemeIfChanged(next.theme, next.mode)
    if (patch.click_through !== undefined) {
      await setTauriOverlayClickthrough(patch.click_through)
    }
    if (patch.overlay_style !== undefined) {
      await setTauriOverlayGeometry(patch.overlay_style)
      if (patch.overlay_style === "stream") {
        pinnedToBottom = true
        scrollStreamToBottomIfPinned()
      }
    }
    await daemon.overlayPrefsSet(next)
    if (seq === prefMutSeq) {
      /* keep latest local state */
    }
  }

  const toggleEditMode = async () => {
    const next = !editMode()
    setEditMode(next)
    // Never leave click-through locked when the user explicitly enters Edit/Resize mode.
    if (next && prefs().click_through) {
      await updatePrefs({ click_through: false })
    }
  }

  const adjustFontSize = (delta: number) => {
    const p = prefs()
    const nextMain = Math.max(12, Math.min(44, p.font_size + delta))
    const patch: Partial<OverlayPrefs> = { font_size: nextMain }
    // Also step independent track overrides if the user customized them in Settings,
    // otherwise A-/A+ would appear completely broken.
    if (p.translation_font_size != null) {
      patch.translation_font_size = Math.max(12, Math.min(56, p.translation_font_size + delta))
    }
    if (p.original_font_size != null) {
      patch.original_font_size = Math.max(10, Math.min(48, p.original_font_size + delta))
    }
    void updatePrefs(patch)
  }

  const syncStateFromDaemon = async () => {
    const stateRes = await daemon.state()
    if (!stateRes) return
    const seq = typeof stateRes.state_seq === "number" ? stateRes.state_seq : null
    if (seq === null || seq >= lastStateSeq) {
      if (seq !== null) lastStateSeq = seq
      if (typeof stateRes.running === "boolean") {
        setListening(stateRes.running)
      }
      if (typeof stateRes.paused === "boolean") {
        setPaused(stateRes.paused)
      }
    }
    const serverLines = (stateRes.lines ?? []).filter((l) => !(l.id === 0 && l.lang === "clear"))
    const serverGen = typeof stateRes.reset_gen === "number" ? stateRes.reset_gen : null
    const now = Date.now()
    const cap = prefs().overlay_style === "stream" ? STREAM_HISTORY_CAP : CINEMA_HISTORY_CAP
    const sliced = serverLines.slice(-cap)

    if (serverGen !== null && lastResetGen !== null && serverGen !== lastResetGen) {
      lastResetGen = serverGen
      setLines(sliced.map((l) => ({ ...l, updated_at: now })))
      scrollStreamToBottomIfPinned()
      return
    }
    if (serverGen !== null && lastResetGen === null) {
      lastResetGen = serverGen
      setLines(sliced.map((l) => ({ ...l, updated_at: now })))
      scrollStreamToBottomIfPinned()
      return
    }
    if (sliced.length === 0) {
      if (lines().length > 0) setLines([])
      return
    }
    // Reconcile missing/updated cues cleanly without resetting unchanged Cinema expiry timers.
    setLines((prev) => {
      const prevMap = new Map(prev.map((l) => [l.id, l]))
      let changed = prev.length !== sliced.length
      const merged = sliced.map((srv) => {
        const cur = prevMap.get(srv.id)
        if (!cur) {
          changed = true
          return { ...srv, updated_at: now }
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
      return changed ? merged : prev
    })
    scrollStreamToBottomIfPinned()
  }

  const syncPrefs = async () => {
    if (document.hidden) return
    const reqSeq = prefMutSeq
    const [p, st] = await Promise.all([daemon.overlayPrefsGet(), daemon.liveStatus()])
    if (st) {
      const seq = typeof st.state_seq === "number" ? st.state_seq : null
      if (seq === null || seq >= lastStateSeq) {
        if (seq !== null) lastStateSeq = seq
        setListening(Boolean(st.running))
        setPaused(Boolean(st.paused))
      }
    }
    void syncStateFromDaemon()
    if (!p || reqSeq !== prefMutSeq) return
    const merged: OverlayPrefs = { ...DEFAULT_OVERLAY_PREFS, ...p }
    const prevStyle = prefs().overlay_style
    const prevCt = prefs().click_through
    setPrefs(merged)
    applyThemeIfChanged(merged.theme, merged.mode)
    if (merged.click_through !== prevCt) {
      void setTauriOverlayClickthrough(merged.click_through)
    }
    if (merged.overlay_style !== prevStyle) {
      void setTauriOverlayGeometry(merged.overlay_style)
      if (merged.overlay_style === "stream") {
        pinnedToBottom = true
        scrollStreamToBottomIfPinned()
      }
    }
  }

  // Smooth direct pointer-based window resize for transparent borderless WebView2 windows.
  const beginResize = async (dir: ResizeDir, e: PointerEvent) => {
    if (e.button !== 0) return
    e.preventDefault()
    e.stopPropagation()
    const target = e.currentTarget as HTMLElement
    const startBounds = await getTauriOverlayBounds()
    if (!startBounds) return

    try {
      target.setPointerCapture(e.pointerId)
    } catch {
      /* fallback to window listeners */
    }
    const startX = e.screenX
    const startY = e.screenY
    let rafId: number | null = null
    let latest = startBounds

    const computeBounds = (screenX: number, screenY: number) => {
      const dx = screenX - startX
      const dy = screenY - startY
      let { x, y, w, h } = startBounds
      const minW = 360
      const minH = 110
      const maxW = 1800
      const maxH = 1000

      if (dir.includes("e")) {
        w = Math.max(minW, Math.min(maxW, startBounds.w + dx))
      }
      if (dir.includes("s")) {
        h = Math.max(minH, Math.min(maxH, startBounds.h + dy))
      }
      if (dir.includes("w")) {
        const nextW = Math.max(minW, Math.min(maxW, startBounds.w - dx))
        x = startBounds.x + (startBounds.w - nextW)
        w = nextW
      }
      if (dir.includes("n")) {
        const nextH = Math.max(minH, Math.min(maxH, startBounds.h - dy))
        y = startBounds.y + (startBounds.h - nextH)
        h = nextH
      }
      return { x: Math.round(x), y: Math.round(y), w: Math.round(w), h: Math.round(h) }
    }

    const onMove = (ev: PointerEvent) => {
      latest = computeBounds(ev.screenX, ev.screenY)
      if (rafId !== null) return
      rafId = requestAnimationFrame(() => {
        rafId = null
        void setTauriOverlayBounds(latest, false)
      })
    }

    const onUp = () => {
      if (rafId !== null) {
        cancelAnimationFrame(rafId)
        rafId = null
      }
      try {
        target.releasePointerCapture(e.pointerId)
      } catch {
        /* ignore */
      }
      window.removeEventListener("pointermove", onMove)
      window.removeEventListener("pointerup", onUp)
      window.removeEventListener("pointercancel", onUp)
      void setTauriOverlayBounds(latest, true)
    }

    window.addEventListener("pointermove", onMove)
    window.addEventListener("pointerup", onUp)
    window.addEventListener("pointercancel", onUp)
  }

  onMount(() => {
    const saved = restoreSavedTheme()
    lastTheme = saved.theme
    lastMode = saved.mode

    let teardown: (() => void) | null = null
    let prefTimer: ReturnType<typeof setInterval> | null = null
    let pruneTimer: ReturnType<typeof setInterval> | null = null
    let offOpen: (() => void) | null = null
    let offSub: (() => void) | null = null
    let offProv: (() => void) | null = null

    const startActive = () => {
      if (!teardown) teardown = initSeaGlassRuntime()
      void syncPrefs()
      if (!prefTimer) prefTimer = setInterval(() => void syncPrefs(), 2500)
      if (!pruneTimer) {
        // Stream mode (and Cinema when auto_hide_sec === 0) keeps translated subtitles
        // on screen until manually cleared — only finalizing stale partials after silence.
        // Cinema mode with auto_hide_sec > 0 drops expired cues to prevent stuck captions.
        pruneTimer = setInterval(() => {
          const keepSubtitles = prefs().overlay_style === "stream" || prefs().auto_hide_sec === 0
          setLines((prev) => {
            if (prev.length === 0) return prev
            const now = Date.now()
            const next = keepSubtitles ? closeStalePartials(prev, now) : pruneExpiredCues(prev, now)
            return next === prev ||
              (next.length === prev.length && next.every((l, i) => l.partial === prev[i].partial))
              ? prev
              : next
          })
        }, 500)
      }
      if (!offOpen) {
        offOpen = onDaemonStreamOpen(() => {
          void syncStateFromDaemon()
        })
      }
      if (!offSub) {
        offSub = subscribeDaemonEvent("subtitle", (raw) => {
          let parsed: LiveLine
          try {
            parsed = JSON.parse(raw) as LiveLine
          } catch {
            return
          }
          const next = { ...parsed, updated_at: Date.now() }
          if (next.id === 0 && next.lang === "clear") {
            setLines([])
            return
          }
          const cap = prefs().overlay_style === "stream" ? STREAM_HISTORY_CAP : CINEMA_HISTORY_CAP
          setLines((prev) => {
            const i = prev.findIndex((x) => x.id === next.id)
            if (i >= 0) {
              const copy = [...prev]
              copy[i] = next
              return copy.slice(-cap)
            }
            return [...prev, next].slice(-cap)
          })
          scrollStreamToBottomIfPinned()
          resetAutoHide()
        })
      }
      if (!offProv) {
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
              const to = `${String(field("to_provider") ?? "fallback")}/${String(field("to_model") ?? "")}`
              setNoticePill(`Promoted → ${to}`)
            } else if (kind === "route.failover" || kind === "failover") {
              const to = field("to")
              if (to !== undefined && to !== null && String(to).trim() !== "") {
                if (field("temporary") === true) {
                  const streakVal = String(field("fail_streak") ?? "?")
                  const thrRaw = Number(field("threshold") ?? 0)
                  setNoticePill(
                    thrRaw > 0
                      ? `Temp fallback (${streakVal}/${thrRaw}) → ${String(to)}`
                      : `Temp fallback (${streakVal}) → ${String(to)}`,
                  )
                } else {
                  setNoticePill(`Failover → ${String(to)}`)
                }
              } else {
                const pid = field("provider_id")
                const reason = field("reason")
                setNoticePill(
                  pid
                    ? `Failover → ${String(pid)}${reason ? ` (${String(reason)})` : ""}`
                    : "Failover → fallback",
                )
              }
            } else if (kind === "budget.warning" || kind === "budget.exceeded") {
              const exceeded = kind === "budget.exceeded" || field("exceeded") === true
              setNoticePill(exceeded ? "Cloud budget reached" : "Cloud budget warning (80%+)")
            } else if (kind === "rate_limit" || kind === "route.rate_limit") {
              setNoticePill("Rate limited — retrying")
            } else {
              return
            }
            if (noticeTimer) clearTimeout(noticeTimer)
            noticeTimer = setTimeout(() => setNoticePill(null), 5000)
          } catch {
            /* ignore malformed event */
          }
        })
      }
    }

    const stopHidden = () => {
      if (prefTimer) {
        clearInterval(prefTimer)
        prefTimer = null
      }
      if (pruneTimer) {
        clearInterval(pruneTimer)
        pruneTimer = null
      }
      if (offOpen) {
        offOpen()
        offOpen = null
      }
      if (offSub) {
        offSub()
        offSub = null
      }
      if (offProv) {
        offProv()
        offProv = null
      }
      if (teardown) {
        teardown()
        teardown = null
      }
    }

    const onVisibility = () => {
      if (document.hidden) stopHidden()
      else startActive()
    }

    const onStorage = () => {
      const s = restoreSavedTheme()
      applyThemeIfChanged(s.theme, s.mode)
      const nextLang = localStorage.getItem("seavoice_ui_lang")
      if (nextLang === "en" || nextLang === "fa" || nextLang === "zh") {
        setUiLang(nextLang)
        document.documentElement.lang = nextLang
        document.documentElement.dir = isRtl(nextLang) ? "rtl" : "ltr"
      }
    }

    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && editMode()) setEditMode(false)
    }

    window.addEventListener("storage", onStorage)
    window.addEventListener("keydown", onKey)
    document.addEventListener("visibilitychange", onVisibility)
    if (!document.hidden) startActive()

    onCleanup(() => {
      if (autoHideTimer) clearTimeout(autoHideTimer)
      if (noticeTimer) clearTimeout(noticeTimer)
      window.removeEventListener("storage", onStorage)
      window.removeEventListener("keydown", onKey)
      document.removeEventListener("visibilitychange", onVisibility)
      stopHidden()
    })
  })

  const latestLine = () => lines()[lines().length - 1]
  // Keep translated lines in Stream mode instead of dropping them after a few cues.
  const visibleStreamLines = () => lines()

  const toggleListen = async () => {
    if (listening() && !paused()) {
      setPaused(true)
      const r = await daemon.livePause()
      if (r.data?.state_seq !== undefined) lastStateSeq = Math.max(lastStateSeq, r.data.state_seq)
      setListening(Boolean(r.data?.running ?? true))
      setPaused(Boolean(r.data?.paused ?? true))
    } else if (listening() && paused()) {
      setPaused(false)
      const r = await daemon.liveResume()
      if (r.data?.state_seq !== undefined) lastStateSeq = Math.max(lastStateSeq, r.data.state_seq)
      setListening(Boolean(r.data?.running ?? true))
      setPaused(Boolean(r.data?.paused ?? false))
    } else {
      const capMode = localStorage.getItem("seavoice_capture_mode") || "system"
      const r = await daemon.liveStart({
        mode: "live",
        loopback_device: localStorage.getItem("seavoice_audio_device") || "default",
        mic_device: localStorage.getItem("seavoice_mic_device") || "default",
        include_loopback: capMode !== "mic",
        include_mic: capMode === "mic" || capMode === "both",
        vad_mode: localStorage.getItem("seavoice_vad_mode") || "auto",
      })
      if (r.data?.state_seq !== undefined) lastStateSeq = Math.max(lastStateSeq, r.data.state_seq)
      setListening(Boolean(r.data?.running))
      setPaused(Boolean(r.data?.paused))
    }
  }

  const cycleDisplayLines = () => {
    const order: Array<OverlayPrefs["display_lines"]> = ["both", "translation", "original"]
    const idx = order.indexOf(prefs().display_lines)
    void updatePrefs({ display_lines: order[(idx + 1) % order.length] })
  }

  const safeColor = (raw?: string) => {
    const s = (raw || "").trim()
    if (!s) return ""
    if (/^#([0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(s)) return s
    if (/^rgba?\([\d.,\s]+\)$/i.test(s)) return s
    return ""
  }

  const lineTextStyle = (line: LiveLine, isTranslation: boolean) => {
    const p = prefs()
    const base = isTranslation
      ? (p.translation_font_size ?? p.font_size)
      : (p.original_font_size ?? Math.max(12, p.font_size - 5))
    const text = isTranslation ? line.translation : line.original
    const size = p.layout_mode === "shrink" && text.length > 70 ? Math.max(11, base - 3) : base
    const customColor = safeColor(isTranslation ? p.translation_color : p.original_color)
    const customBg = safeColor(isTranslation ? p.translation_bg : p.original_bg)
    const trackOpacity = isTranslation
      ? (p.translation_opacity ?? 1)
      : (p.original_opacity ?? 0.82)
    return {
      "font-size": `${size}px`,
      "font-weight": isTranslation ? (line.partial ? "500" : "700") : "500",
      "font-style": line.partial ? "italic" : "normal",
      opacity: line.partial ? String(Math.min(0.84, trackOpacity)) : String(trackOpacity),
      "white-space": p.layout_mode === "ellipsis" ? "nowrap" : "normal",
      overflow: p.layout_mode === "ellipsis" ? "hidden" : "visible",
      "text-overflow": p.layout_mode === "ellipsis" ? "ellipsis" : "clip",
      ...(customColor ? { color: customColor } : {}),
      ...(customBg ? { background: customBg, padding: "2px 8px", "border-radius": "8px" } : {}),
    } as const
  }

  // Long cues break into readable lines instead of a wall of text;
  // ellipsis layout keeps its single nowrap line by design.
  const wrapped = (text: string) =>
    prefs().layout_mode === "ellipsis" ? [text] : wrapCueText(text)

  const showOriginal = () => prefs().display_lines !== "translation"
  const showTranslation = () => prefs().display_lines !== "original"

  const cinemaBgAlpha = () => Math.max(0, Math.min(0.95, prefs().glass_tint))

  return (
    <div
      class={`sv-movie-shell ${prefs().overlay_style === "cinema" ? "is-cinema" : "is-stream"} ${
        silentHidden() ? "is-silent" : ""
      } ${editMode() ? "is-edit" : ""} ${prefs().text_outline ? "has-outline" : ""}`}
      style={{
        opacity: silentHidden() ? "0" : String(prefs().opacity),
        "--sv-ov-alpha": String(cinemaBgAlpha()),
      }}
      onMouseEnter={() => setHovered(true)}
      onMouseLeave={() => setHovered(false)}
    >
      {/* Whisper-quiet hover toolbar (always visible in Stream mode, edit mode, or on hover) */}
      <div
        class={`sv-movie-bar ${hovered() || editMode() || prefs().overlay_style === "stream" ? "is-shown" : ""}`}
        aria-hidden={!(hovered() || editMode() || prefs().overlay_style === "stream")}
        data-tauri-drag-region
        onDblClick={() => void toggleEditMode()}
      >
        <div class="sv-movie-bar__drag" data-tauri-drag-region>
          <span class={`sv-status-dot ${listening() && paused() ? "is-paused" : listening() ? "is-live" : ""}`} />
          <span class="sv-movie-bar__title" data-tauri-drag-region>
            {editMode() ? ot("ov_drag_hint", "Drag bar to move · Pull edges to resize · Esc") : "SeaVoice"}
          </span>
        </div>

        <div class="sv-movie-bar__actions" onDblClick={(e) => e.stopPropagation()}>
          <button
            type="button"
            tabIndex={barInteractive() ? 0 : -1}
            class="sv-ov-pill"
            title={listening() && !paused() ? ot("live_pause", "Pause") : listening() && paused() ? ot("live_resume", "Resume") : ot("live_start", "Start listening")}
            onClick={() => void toggleListen()}
          >
            {listening() && !paused() ? "❚❚" : "▶"}
          </button>
          <button
            type="button"
            tabIndex={barInteractive() ? 0 : -1}
            class="sv-ov-pill"
            title="Cycle visible lines (Both / Translation / Original)"
            onClick={cycleDisplayLines}
          >
            {prefs().display_lines === "both" ? "2L" : prefs().display_lines === "translation" ? "TR" : "OR"}
          </button>
          <button
            type="button"
            tabIndex={barInteractive() ? 0 : -1}
            class="sv-ov-pill"
            title="Decrease font size"
            onClick={() => adjustFontSize(-2)}
          >
            A-
          </button>
          <button
            type="button"
            tabIndex={barInteractive() ? 0 : -1}
            class="sv-ov-pill"
            title="Increase font size"
            onClick={() => adjustFontSize(2)}
          >
            A+
          </button>
          <button
            type="button"
            tabIndex={barInteractive() ? 0 : -1}
            class={`sv-ov-pill ${editMode() ? "is-active" : ""}`}
            title="Move & resize overlay"
            aria-pressed={editMode()}
            onClick={() => void toggleEditMode()}
          >
            {editMode() ? ot("hub_done", "Done") : ot("hub_edit", "Edit")}
          </button>
          <button
            type="button"
            tabIndex={barInteractive() ? 0 : -1}
            class="sv-ov-pill"
            title="Switch Cinema Bar / Glass Stream"
            onClick={() =>
              void updatePrefs({ overlay_style: prefs().overlay_style === "cinema" ? "stream" : "cinema" })
            }
          >
            {prefs().overlay_style === "cinema" ? ot("ov_style_stream", "Stream") : ot("ov_style_cinema", "Cinema")}
          </button>
          <button
            type="button"
            tabIndex={barInteractive() ? 0 : -1}
            class={`sv-ov-pill ${prefs().click_through ? "is-active" : ""}`}
            title={ot("ov_lock_hint", "Lock click-through over movies (unlock from tray or Settings)")}
            onClick={() => void updatePrefs({ click_through: !prefs().click_through })}
          >
            {prefs().click_through ? ot("ov_locked", "Locked") : ot("ov_lock", "Lock")}
          </button>
          <button
            type="button"
            tabIndex={barInteractive() ? 0 : -1}
            class="sv-ov-pill"
            title={ot("ov_hide", "Hide overlay")}
            onClick={() => void setTauriOverlayVisible(false)}
          >
            ×
          </button>
        </div>
      </div>
      <Show when={noticePill()}>
        {(msg) => (
          <div class="sv-movie-notice">
            <span class="sv-failover-pill" role="status" aria-live="polite">
              {msg()}
            </span>
          </div>
        )}
      </Show>
      <Show when={prefs().overlay_style === "cinema"}>
        <div class="sv-cinema-stage" data-tauri-drag-region>
          <Show when={latestLine()}>
            {(line) => {
              const sid = () => parseSpeakerId(line().speaker)
              const isYou = () => line().speaker === "you"
              const accentStyle = () =>
                sid() != null
                  ? { "border-inline-start-color": speakerColorSlot(sid()).accentVar }
                  : undefined
              return (
              <div
                class={`sv-cinema-glass ${prefs().swap_order ? "is-swapped" : ""}`}
                style={accentStyle()}
                data-tauri-drag-region
              >
                <Show when={sid() != null || isYou()}>
                  <div class="sv-speaker-label-chip" style={{ color: sid() != null ? speakerColorSlot(sid()).accentVar : undefined }}>
                    {isYou() ? ot("spk_you", "You") : `${ot("spk_prefix", "Speaker")} ${sid()}`}
                  </div>
                </Show>
                <Show when={showOriginal() && line().original}>
                  <For each={wrapped(line().original)}>
                    {(part) => (
                      <div class="sv-cinema-orig sv-bidi" dir="auto" style={lineTextStyle(line(), false)}>
                        {part}
                      </div>
                    )}
                  </For>
                </Show>
                <Show when={showTranslation() && (line().translation || line().original)}>
                  <For each={wrapped(line().translation || line().original)}>
                    {(part) => (
                      <div class="sv-cinema-trans sv-bidi" dir="auto" style={lineTextStyle(line(), true)}>
                        {part}
                      </div>
                    )}
                  </For>
                </Show>
              </div>
              )
            }}
          </Show>
        </div>
      </Show>

      {/* STREAM MODE: Translucent frosted Sea Glass card feed (keeps translated cues until cleared) */}
      <Show when={prefs().overlay_style === "stream"}>
        <div class="sv-stream-glass">
          <div
            ref={streamEl}
            class="sv-stream-scroll"
            onScroll={(e) => {
              const el = e.currentTarget
              pinnedToBottom = el.scrollHeight - el.scrollTop - el.clientHeight < 48
            }}
          >
            <Show
              when={visibleStreamLines().length > 0}
              fallback={
                <div class="sv-stream-empty">
                  {listening() && paused()
                    ? ot("ov_paused_hint", "Paused · Press ▶ to resume instantly")
                    : listening()
                      ? ot("ov_listening_hint", "Listening for speech…")
                      : ot("ov_ready_hint", "Ready · Press ▶ to start live subtitles")}
                </div>
              }
            >
              <div class="sv-stream-list sv-selectable">
                <For each={visibleStreamLines()}>
                  {(line, idx) => {
                    const isLatest = () => idx() === visibleStreamLines().length - 1
                    const sid = () => parseSpeakerId(line.speaker)
                    const isYou = () => line.speaker === "you"
                    return (
                      <article
                        class={`sv-stream-card ${isLatest() ? "is-latest" : ""} ${prefs().swap_order ? "is-swapped" : ""}`}
                        style={
                          sid() != null
                            ? { "border-inline-start": `3px solid ${speakerColorSlot(sid()).accentVar}` }
                            : undefined
                        }
                      >
                        <Show when={showOriginal() && line.original}>
                          <div class="sv-stream-meta">
                            <span class="sv-stream-lang">{(line.lang || "AUTO").toUpperCase()}</span>
                            <Show when={sid() != null || isYou()}>
                              <span class="sv-speaker-label-chip" style={{ color: sid() != null ? speakerColorSlot(sid()).accentVar : undefined }}>
                                {isYou() ? ot("spk_you", "You") : `${ot("spk_prefix", "Speaker")} ${sid()}`}
                              </span>
                            </Show>
                            <span class="sv-stream-orig sv-bidi" dir="auto" style={lineTextStyle(line, false)}>
                              <For each={wrapped(line.original)}>
                                {(part) => <span class="sv-cue-line">{part}</span>}
                              </For>
                            </span>
                          </div>
                        </Show>
                        <Show when={showTranslation()}>
                          <div class="sv-stream-trans sv-bidi" dir="auto" style={lineTextStyle(line, true)}>
                            <For each={wrapped(line.translation || line.original)}>
                              {(part) => <span class="sv-cue-line">{part}</span>}
                            </For>
                          </div>
                        </Show>
                      </article>
                    )
                  }}
                </For>
              </div>
            </Show>
          </div>
          <Show when={editMode()}>
            <div
              class="sv-rz-grip is-edit"
              title="Drag to resize overlay"
              onPointerDown={(e) => void beginResize("se", e)}
              onDblClick={(e) => e.stopPropagation()}
            />
          </Show>
        </div>
      </Show>

      {/* Explicit resize edges & corner grips (active in Edit mode; Cinema mode keeps SE grip) */}
      <Show when={editMode()}>
        <>
          <div class="sv-rz sv-rz--n" onPointerDown={(e) => void beginResize("n", e)} onDblClick={(e) => e.stopPropagation()} />
          <div class="sv-rz sv-rz--s" onPointerDown={(e) => void beginResize("s", e)} onDblClick={(e) => e.stopPropagation()} />
          <div class="sv-rz sv-rz--e" onPointerDown={(e) => void beginResize("e", e)} onDblClick={(e) => e.stopPropagation()} />
          <div class="sv-rz sv-rz--w" onPointerDown={(e) => void beginResize("w", e)} onDblClick={(e) => e.stopPropagation()} />
          <div class="sv-rz sv-rz--nw" onPointerDown={(e) => void beginResize("nw", e)} onDblClick={(e) => e.stopPropagation()} />
          <div class="sv-rz sv-rz--ne" onPointerDown={(e) => void beginResize("ne", e)} onDblClick={(e) => e.stopPropagation()} />
          <div class="sv-rz sv-rz--sw" onPointerDown={(e) => void beginResize("sw", e)} onDblClick={(e) => e.stopPropagation()} />
        </>
      </Show>
      <Show when={prefs().overlay_style === "cinema" && editMode()}>
        <div
          class="sv-rz-grip is-edit"
          title="Drag to resize overlay"
          onPointerDown={(e) => void beginResize("se", e)}
          onDblClick={(e) => e.stopPropagation()}
        />
      </Show>
    </div>
  )
}

const el = document.getElementById("overlay-root")
if (el) {
  render(() => <FloatingOverlay />, el)
}
