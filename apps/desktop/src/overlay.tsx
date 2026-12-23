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
import { pruneExpiredCues, wrapCueText } from "@seavoice/protocol"
import {
  DAEMON_BASE,
  DEFAULT_OVERLAY_PREFS,
  daemon,
  setTauriOverlayClickthrough,
  setTauriOverlayGeometry,
  setTauriOverlayVisible,
  type OverlayPrefs,
} from "./lib/daemon.js"

interface LiveLine {
  id: number
  speaker?: string
  original: string
  translation: string
  lang: string
  partial?: boolean
  /** Client-side last-upsert time; drives silence-close and display cap. */
  updated_at: number
}

function FloatingOverlay() {
  const [prefs, setPrefs] = createSignal<OverlayPrefs>({ ...DEFAULT_OVERLAY_PREFS })
  const [hovered, setHovered] = createSignal(false)
  const [editMode, setEditMode] = createSignal(false)
  const [silentHidden, setSilentHidden] = createSignal(false)
  const [listening, setListening] = createSignal(false)
  const [lines, setLines] = createSignal<LiveLine[]>([])

  let lastTheme: ThemeId | null = null
  let lastMode: ModeId | null = null
  let autoHideTimer: ReturnType<typeof setTimeout> | null = null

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
    const next = { ...prefs(), ...patch }
    setPrefs(next)
    applyThemeIfChanged(next.theme, next.mode)
    if (patch.click_through !== undefined) {
      await setTauriOverlayClickthrough(patch.click_through)
    }
    if (patch.overlay_style !== undefined) {
      await setTauriOverlayGeometry(patch.overlay_style)
    }
    await daemon.overlayPrefsSet(next)
  }

  const syncPrefs = async () => {
    if (document.hidden) return
    const [p, st] = await Promise.all([daemon.overlayPrefsGet(), daemon.liveStatus()])
    if (st) setListening(Boolean(st.running))
    if (!p) return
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
    }
  }

  onMount(() => {
    const saved = restoreSavedTheme()
    lastTheme = saved.theme
    lastMode = saved.mode

    let teardown: (() => void) | null = null
    let prefTimer: ReturnType<typeof setInterval> | null = null
    let pruneTimer: ReturnType<typeof setInterval> | null = null
    let es: EventSource | null = null

    const startActive = () => {
      if (!teardown) teardown = initSeaGlassRuntime()
      void syncPrefs()
      if (!prefTimer) prefTimer = setInterval(() => void syncPrefs(), 2500)
      if (!pruneTimer) {
        // Silence-close + display cap: a cue that stops updating must not
        // stick on screen (46s stuck subtitle in the Chinese stress test).
        pruneTimer = setInterval(() => {
          setLines((prev) => {
            const next = pruneExpiredCues(prev, Date.now())
            return next.length === prev.length &&
              next.every((l, i) => l.partial === prev[i].partial)
              ? prev
              : next
          })
        }, 500)
      }
      if (!es) {
        try {
          es = new EventSource(`${DAEMON_BASE}/api/events`)
          es.onmessage = (ev) => {
            let parsed: LiveLine
            try {
              parsed = JSON.parse(ev.data) as LiveLine
            } catch {
              return
            }
            const next = { ...parsed, updated_at: Date.now() }
            if (next.id === 0 && next.lang === "clear") {
              setLines([])
              return
            }
            setLines((prev) => {
              const i = prev.findIndex((x) => x.id === next.id)
              if (i >= 0) {
                const copy = [...prev]
                copy[i] = next
                return copy.slice(-6)
              }
              return [...prev, next].slice(-6)
            })
            resetAutoHide()
          }
        } catch {
          /* standalone preview */
        }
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
      if (es) {
        es.close()
        es = null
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
      window.removeEventListener("storage", onStorage)
      window.removeEventListener("keydown", onKey)
      document.removeEventListener("visibilitychange", onVisibility)
      stopHidden()
    })
  })

  const latestLine = () => lines()[lines().length - 1]
  const visibleStreamLines = () => (prefs().layout_mode === "rollup" ? lines().slice(-3) : lines().slice(-4))

  const toggleListen = async () => {
    if (listening()) {
      await daemon.liveStop()
      setListening(false)
    } else {
      const r = await daemon.liveStart({ mode: "live" })
      setListening(Boolean(r.data?.running))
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
      onDblClick={() => setEditMode((v) => !v)}
    >
      {/* Whisper-quiet hover toolbar (hidden completely while watching movies unless hovered or editing) */}
      <div
        class={`sv-movie-bar ${hovered() || editMode() || prefs().overlay_style === "stream" ? "is-shown" : ""}`}
        data-tauri-drag-region
      >
        <div class="sv-movie-bar__drag" data-tauri-drag-region>
          <span class={`sv-status-dot ${listening() ? "is-live" : ""}`} />
          <span class="sv-movie-bar__title" data-tauri-drag-region>
            {editMode() ? "Drag to move · Double-click / Esc to finish" : "SeaVoice"}
          </span>
        </div>

        <div class="sv-movie-bar__actions">
          <button
            type="button"
            class="sv-ov-pill"
            title={listening() ? "Pause listening" : "Start listening"}
            onClick={() => void toggleListen()}
          >
            {listening() ? "❚❚" : "▶"}
          </button>
          <button
            type="button"
            class="sv-ov-pill"
            title="Cycle visible lines (Both / Translation / Original)"
            onClick={cycleDisplayLines}
          >
            {prefs().display_lines === "both" ? "2L" : prefs().display_lines === "translation" ? "TR" : "OR"}
          </button>
          <button
            type="button"
            class="sv-ov-pill"
            title="Decrease font size"
            onClick={() => void updatePrefs({ font_size: Math.max(13, prefs().font_size - 2) })}
          >
            A-
          </button>
          <button
            type="button"
            class="sv-ov-pill"
            title="Increase font size"
            onClick={() => void updatePrefs({ font_size: Math.min(36, prefs().font_size + 2) })}
          >
            A+
          </button>
          <button
            type="button"
            class="sv-ov-pill"
            title="Switch Cinema Bar / Glass Stream"
            onClick={() =>
              void updatePrefs({ overlay_style: prefs().overlay_style === "cinema" ? "stream" : "cinema" })
            }
          >
            {prefs().overlay_style === "cinema" ? "Stream" : "Cinema"}
          </button>
          <button
            type="button"
            class={`sv-ov-pill ${prefs().click_through ? "is-active" : ""}`}
            title="Lock click-through over movies (unlock from tray or Settings)"
            onClick={() => void updatePrefs({ click_through: !prefs().click_through })}
          >
            {prefs().click_through ? "Locked" : "Lock"}
          </button>
          <button
            type="button"
            class="sv-ov-pill"
            title="Hide overlay"
            onClick={() => void setTauriOverlayVisible(false)}
          >
            ×
          </button>
        </div>
      </div>

      {/* CINEMA MODE: Clean frosted glass movie subtitle bar (LiveTranslate SubtitleWindow spirit) */}
      <Show when={prefs().overlay_style === "cinema"}>
        <div class="sv-cinema-stage" data-tauri-drag-region>
          <Show when={latestLine()}>
            {(line) => (
              <div
                class={`sv-cinema-glass ${prefs().swap_order ? "is-swapped" : ""}`}
                data-tauri-drag-region
              >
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
            )}
          </Show>
        </div>
      </Show>

      {/* STREAM MODE: Translucent frosted Sea Glass card feed (shows movie/desktop behind glass) */}
      <Show when={prefs().overlay_style === "stream"}>
        <div class="sv-stream-glass">
          <div class="sv-stream-list sv-selectable">
            <For each={visibleStreamLines()}>
              {(line, idx) => {
                const isLatest = () => idx() === visibleStreamLines().length - 1
                return (
                  <article class={`sv-stream-card ${isLatest() ? "is-latest" : ""} ${prefs().swap_order ? "is-swapped" : ""}`}>
                    <Show when={showOriginal() && line.original}>
                      <div class="sv-stream-meta">
                        <span class="sv-stream-lang">{(line.lang || "AUTO").toUpperCase()}</span>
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
        </div>
      </Show>
    </div>
  )
}

const el = document.getElementById("overlay-root")
if (el) {
  render(() => <FloatingOverlay />, el)
}
