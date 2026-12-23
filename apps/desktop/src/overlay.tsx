import "@seavoice/sea-glass-kit/sea-glass.css"
import "@seavoice/sea-glass-kit/sea-glass-components.css"
import "@seavoice/sea-glass-kit/rtl.css"
import "./styles/app.css"

import { createSignal, For, onCleanup, onMount } from "solid-js"
import { render } from "solid-js/web"
import {
  applyMode,
  applyTheme,
  glassClass,
  initSeaGlassRuntime,
  restoreSavedTheme,
  type ModeId,
  type ThemeId,
} from "@seavoice/sea-glass-kit"
import { DAEMON_BASE, daemon, setTauriOverlayClickthrough } from "./lib/daemon.js"

interface LiveLine {
  id: number
  speaker?: string
  original: string
  translation: string
  lang: string
  partial?: boolean
}

function FloatingOverlay() {
  const [fontSize, setFontSize] = createSignal(17)
  const [opacity, setOpacity] = createSignal(0.94)
  const [layoutMode, setLayoutMode] = createSignal<"wrap" | "ellipsis" | "shrink" | "rollup">("rollup")
  const [clickThrough, setClickThrough] = createSignal(false)
  const [lines, setLines] = createSignal<LiveLine[]>([
    {
      id: 1,
      lang: "JA",
      original: "SeaVoice リアルタイム字幕オーバーレイ",
      translation: "زیرنویس زنده شیشه‌ای SeaVoice آماده است — نوار بالا را بکشید تا جابه‌جا شود",
      partial: false,
    },
  ])

  const syncPrefs = async () => {
    const p = await daemon.overlayPrefsGet()
    if (!p) return
    if (p.font_size) setFontSize(p.font_size)
    if (p.opacity) setOpacity(p.opacity)
    if (p.layout_mode) setLayoutMode(p.layout_mode as "wrap" | "ellipsis" | "shrink" | "rollup")
    if (p.theme === "sea" || p.theme === "dune" || p.theme === "mineral") applyTheme(p.theme as ThemeId)
    if (p.mode === "day" || p.mode === "dusk") applyMode(p.mode as ModeId)
  }

  onMount(() => {
    const saved = restoreSavedTheme()
    applyTheme(saved.theme)
    applyMode(saved.mode)
    const teardown = initSeaGlassRuntime()
    void syncPrefs()

    const onStorage = () => {
      const s = restoreSavedTheme()
      applyTheme(s.theme)
      applyMode(s.mode)
    }
    window.addEventListener("storage", onStorage)
    const prefTimer = setInterval(() => void syncPrefs(), 2000)

    let es: EventSource | null = null
    try {
      es = new EventSource(`${DAEMON_BASE}/api/events`)
      es.onmessage = (ev) => {
        const next = JSON.parse(ev.data) as LiveLine
        setLines((prev) => {
          const i = prev.findIndex((x) => x.id === next.id)
          if (i >= 0) {
            const copy = [...prev]
            copy[i] = next
            return copy.slice(-4)
          }
          return [...prev, next].slice(-4)
        })
      }
    } catch {
      /* standalone preview */
    }
    onCleanup(() => {
      window.removeEventListener("storage", onStorage)
      clearInterval(prefTimer)
      es?.close()
      teardown()
    })
  })

  const textStyle = (line: LiveLine) => {
    const mode = layoutMode()
    const baseSize = mode === "shrink" && line.translation.length > 65 ? Math.max(13, fontSize() - 3) : fontSize()
    return {
      "font-weight": line.partial ? "500" : "700",
      "font-style": line.partial ? "italic" : "normal",
      opacity: line.partial ? "0.78" : "1",
      "font-size": `${baseSize}px`,
      "white-space": mode === "ellipsis" ? "nowrap" : "normal",
      overflow: mode === "ellipsis" ? "hidden" : "visible",
      "text-overflow": mode === "ellipsis" ? "ellipsis" : "clip",
    } as const
  }

  return (
    <div
      class={`${glassClass("card")} sv-overlay-card`}
      style={{ opacity: String(opacity()), "max-height": "100vh", overflow: "hidden" }}
    >
      <div
        class="sv-row sv-space"
        data-tauri-drag-region
        style={{ cursor: "grab", "user-select": "none" }}
      >
        <strong data-tauri-drag-region>SeaVoice Live</strong>
        <div class="sv-row">
          <button
            type="button"
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => setFontSize((s) => Math.max(12, s - 2))}
          >
            A-
          </button>
          <button
            type="button"
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => setFontSize((s) => Math.min(30, s + 2))}
          >
            A+
          </button>
          <button
            type="button"
            class={`${glassClass(clickThrough() ? "blue" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={async () => {
              const next = !clickThrough()
              setClickThrough(next)
              await setTauriOverlayClickthrough(next)
            }}
          >
            {clickThrough() ? "Locked" : layoutMode()}
          </button>
        </div>
      </div>
      <div class="sv-list sv-selectable">
        <For each={layoutMode() === "rollup" ? lines().slice(-2) : lines()}>
          {(line) => (
            <div>
              <div class="sv-muted sv-bidi" dir="auto" style={{ "font-size": `${Math.max(11, fontSize() - 4)}px` }}>
                {line.original}
              </div>
              <div class="sv-bidi" dir="auto" style={textStyle(line)}>
                {line.translation}
              </div>
            </div>
          )}
        </For>
      </div>
    </div>
  )
}

const el = document.getElementById("overlay-root")
if (el) {
  render(() => <FloatingOverlay />, el)
}
