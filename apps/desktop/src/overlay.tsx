import "@seavoice/sea-glass-kit/sea-glass.css"
import "@seavoice/sea-glass-kit/sea-glass-components.css"
import "@seavoice/sea-glass-kit/rtl.css"
import "./styles/app.css"

import { createSignal, For, onCleanup, onMount } from "solid-js"
import { render } from "solid-js/web"
import { glassClass, initSeaGlassRuntime } from "@seavoice/sea-glass-kit"

interface LiveLine {
  id: number
  original: string
  translation: string
  lang: string
}

function FloatingOverlay() {
  const [lines, setLines] = createSignal<LiveLine[]>([
    {
      id: 1,
      lang: "JA",
      original: "SeaVoice リアルタイム字幕オーバーレイ",
      translation: "زیرنویس زنده شیشه‌ای SeaVoice آماده است",
    },
  ])

  onMount(() => {
    const teardown = initSeaGlassRuntime()
    let es: EventSource | null = null
    try {
      es = new EventSource("http://127.0.0.1:8787/api/events")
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
      /* daemon optional during standalone preview */
    }
    onCleanup(() => {
      es?.close()
      teardown()
    })
  })

  return (
    <div class={`${glassClass("card")} sv-overlay-card`}>
      <div class="sv-row sv-space">
        <strong>SeaVoice Live</strong>
        <span class={`${glassClass("mint", { still: true })} sv-badge`}>Click-Through Ready</span>
      </div>
      <div class="sv-list sv-selectable">
        <For each={lines()}>
          {(line) => (
            <div>
              <div class="sv-muted sv-bidi" dir="auto">
                {line.original}
              </div>
              <div class="sv-bidi" dir="auto" style={{ "font-weight": "700", "font-size": "16px" }}>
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
