// Sea Glass UI runtime engine for SeaVoice — directly aligned with danielsolo707/sea-glass-ui.
// Single light source (--sg-sx / --sg-sy), aimable flashlight, radial theme wave,
// caustic pointer ripples, elastic nav-puck glide, and opt-in Web Audio Foley.

export type ThemeId = "sea" | "dune" | "mineral"
export type ModeId = "day" | "dusk"
export type PigmentSlot =
  | "mint"
  | "coral"
  | "amber"
  | "blue"
  | "magenta"
  | "teal"
  | "green"
  | "green-soft"
  | "mint-track"
  | "card"
  | "gray"
  | "white"

export const THEME_LIST: ReadonlyArray<{ id: ThemeId; label: string; labelFa: string; swatchA: string; swatchB: string }> = [
  { id: "sea", label: "Sea glass", labelFa: "شیشه دریایی", swatchA: "#d7f8f2", swatchB: "#aee9e0" },
  { id: "dune", label: "Dune glass", labelFa: "شیشه کویری", swatchA: "#fde4cf", swatchB: "#f3b88b" },
  { id: "mineral", label: "Mineral glass", labelFa: "شیشه معدنی", swatchA: "#e4effa", swatchB: "#bcd3ee" },
]

const THEME_KEY = "sg-theme"
const MODE_KEY = "sg-mode"
const SOUND_KEY = "sg-sound"

export function prefersReducedMotion(): boolean {
  return typeof window !== "undefined" && window.matchMedia("(prefers-reduced-motion: reduce)").matches
}

export function glassClass(
  slot: PigmentSlot,
  opts?: { button?: boolean; ripple?: boolean; still?: boolean; extra?: string },
): string {
  const parts = ["sg", `sg--${slot}`]
  if (opts?.button) parts.push("sg--button")
  if (opts?.ripple) parts.push("sg--ripple")
  if (opts?.still) parts.push("sg--still")
  if (opts?.extra) parts.push(opts.extra)
  return parts.join(" ")
}

/** Synthesized Web Audio Foley (off by default, zero audio files, never autoplays). */
class SeaGlassFoley {
  private enabled = false
  private ctx: AudioContext | null = null
  private lastTick = 0

  constructor() {
    try {
      this.enabled = localStorage.getItem(SOUND_KEY) === "on"
    } catch {
      this.enabled = false
    }
  }

  isEnabled(): boolean {
    return this.enabled
  }

  setEnabled(next: boolean): void {
    this.enabled = next
    try {
      localStorage.setItem(SOUND_KEY, next ? "on" : "off")
    } catch {
      /* optional */
    }
    if (!next && this.ctx && this.ctx.state === "running") {
      void this.ctx.suspend()
    }
  }

  private ensureContext(): AudioContext | null {
    if (!this.enabled || typeof window === "undefined") return null
    const AC = window.AudioContext || (window as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext
    if (!AC) return null
    if (!this.ctx) this.ctx = new AC()
    if (this.ctx.state === "suspended") void this.ctx.resume()
    return this.ctx
  }

  glassTap(): void {
    const ctx = this.ensureContext()
    if (!ctx) return
    const now = ctx.currentTime
    const osc1 = ctx.createOscillator()
    const osc2 = ctx.createOscillator()
    const gain = ctx.createGain()
    osc1.type = "sine"
    osc2.type = "triangle"
    osc1.frequency.setValueAtTime(880, now)
    osc2.frequency.setValueAtTime(1320, now)
    gain.gain.setValueAtTime(0.045, now)
    gain.gain.exponentialRampToValueAtTime(0.0008, now + 0.075)
    osc1.connect(gain)
    osc2.connect(gain)
    gain.connect(ctx.destination)
    osc1.start(now)
    osc2.start(now)
    osc1.stop(now + 0.08)
    osc2.stop(now + 0.08)
  }

  puckGlide(): void {
    const ctx = this.ensureContext()
    if (!ctx) return
    const now = ctx.currentTime
    const osc = ctx.createOscillator()
    const gain = ctx.createGain()
    osc.type = "sine"
    osc.frequency.setValueAtTime(340, now)
    osc.frequency.exponentialRampToValueAtTime(520, now + 0.11)
    gain.gain.setValueAtTime(0.035, now)
    gain.gain.exponentialRampToValueAtTime(0.0008, now + 0.12)
    osc.connect(gain)
    gain.connect(ctx.destination)
    osc.start(now)
    osc.stop(now + 0.125)
  }

  themeChime(): void {
    const ctx = this.ensureContext()
    if (!ctx) return
    const notes = [523.25, 659.25, 783.99]
    const now = ctx.currentTime
    notes.forEach((freq, i) => {
      const osc = ctx.createOscillator()
      const gain = ctx.createGain()
      osc.type = "sine"
      osc.frequency.setValueAtTime(freq, now + i * 0.055)
      gain.gain.setValueAtTime(0.03, now + i * 0.055)
      gain.gain.exponentialRampToValueAtTime(0.0008, now + i * 0.055 + 0.14)
      osc.connect(gain)
      gain.connect(ctx.destination)
      osc.start(now + i * 0.055)
      osc.stop(now + i * 0.055 + 0.15)
    })
  }

  sliderTick(ratio: number): void {
    const nowMs = performance.now()
    if (nowMs - this.lastTick < 42) return
    this.lastTick = nowMs
    const ctx = this.ensureContext()
    if (!ctx) return
    const now = ctx.currentTime
    const osc = ctx.createOscillator()
    const gain = ctx.createGain()
    osc.type = "triangle"
    osc.frequency.setValueAtTime(420 + Math.max(0, Math.min(1, ratio)) * 460, now)
    gain.gain.setValueAtTime(0.022, now)
    gain.gain.exponentialRampToValueAtTime(0.0008, now + 0.025)
    osc.connect(gain)
    gain.connect(ctx.destination)
    osc.start(now)
    osc.stop(now + 0.03)
  }
}

export const foley = new SeaGlassFoley()

let waveTimer = 0

function radialWave(origin?: { x: number; y: number }): void {
  if (!origin || prefersReducedMotion()) return
  const pieces = Array.from(document.querySelectorAll<HTMLElement>(".sg"))
  let max = 1
  const distances = pieces.map((piece) => {
    const box = piece.getBoundingClientRect()
    const d = Math.hypot(box.left + box.width / 2 - origin.x, box.top + box.height / 2 - origin.y)
    max = Math.max(max, d)
    return { piece, d }
  })
  for (const { piece, d } of distances) {
    piece.style.setProperty("--sg-td", `${Math.round((d / max) * 440)}ms`)
  }
  window.clearTimeout(waveTimer)
  waveTimer = window.setTimeout(() => {
    for (const { piece } of distances) piece.style.removeProperty("--sg-td")
  }, 1750)
}

export function applyTheme(theme: ThemeId, origin?: { x: number; y: number }): void {
  const root = document.documentElement
  root.dataset.theme = theme
  try {
    localStorage.setItem(THEME_KEY, theme)
  } catch {
    /* optional */
  }
  radialWave(origin)
  foley.themeChime()
  window.dispatchEvent(new CustomEvent<ThemeId>("sg:theme", { detail: theme }))
}

export function applyMode(mode: ModeId, origin?: { x: number; y: number }): void {
  const root = document.documentElement
  root.dataset.sgMode = mode
  try {
    localStorage.setItem(MODE_KEY, mode)
  } catch {
    /* optional */
  }
  radialWave(origin)
  window.dispatchEvent(new CustomEvent<ModeId>("sg:mode", { detail: mode }))
}

export function restoreSavedTheme(): { theme: ThemeId; mode: ModeId } {
  let theme: ThemeId = "sea"
  let mode: ModeId = "day"
  try {
    const t = localStorage.getItem(THEME_KEY)
    if (t === "sea" || t === "dune" || t === "mineral") theme = t
    const m = localStorage.getItem(MODE_KEY)
    if (m === "day" || m === "dusk") mode = m
  } catch {
    /* optional */
  }
  document.documentElement.dataset.theme = theme
  document.documentElement.dataset.sgMode = mode
  return { theme, mode }
}

/** Single directional light source tracking cursor across all `.sg` surfaces + pointer ripples. */
export function initSeaGlassRuntime(): () => void {
  if (typeof window === "undefined") return () => {}

  type Piece = { el: HTMLElement; cx: number; cy: number; sx: number; sy: number; tx: number; ty: number; visible: boolean }
  const pieces = new Map<HTMLElement, Piece>()
  const root = document.documentElement
  const reduce = prefersReducedMotion()

  let pointerX: number | null = null
  let pointerY: number | null = null
  let aiming = false
  let measureTimer = 0
  let rafId = 0

  const collect = () => {
    document.querySelectorAll<HTMLElement>(".sg").forEach((el) => {
      if (el.classList.contains("sg--still") || pieces.has(el)) return
      pieces.set(el, { el, cx: 0, cy: 0, sx: 6, sy: 10, tx: 6, ty: 10, visible: true })
    })
  }

  const defaults = (): [number, number] => (root.dataset.sgMode === "dusk" ? [0.18, 0.98] : [0.51, 0.86])

  const frame = () => {
    let moving = false
    for (const p of pieces.values()) {
      if (!p.visible) continue
      p.sx += (p.tx - p.sx) * 0.14
      p.sy += (p.ty - p.sy) * 0.14
      if (Math.abs(p.tx - p.sx) > 0.02 || Math.abs(p.ty - p.sy) > 0.02) moving = true
      p.el.style.setProperty("--sg-sx", p.sx.toFixed(2))
      p.el.style.setProperty("--sg-sy", p.sy.toFixed(2))
    }
    aiming = moving
    if (moving) rafId = requestAnimationFrame(frame)
  }

  const aim = () => {
    if (reduce) return
    const [ddx, ddy] = defaults()
    const torch = root.dataset.sgTorch === "on"
    for (const p of pieces.values()) {
      if (!p.visible) continue
      let dx = ddx
      let dy = ddy
      let mag = torch ? 13 : 11.5
      if (pointerX !== null && pointerY !== null) {
        const vx = p.cx - pointerX
        const vy = p.cy - pointerY
        const len = Math.hypot(vx, vy) || 1
        const inf = Math.min(1, len / 190) * (torch ? 0.92 : 0.65)
        dx = ddx + (vx / len - ddx) * inf
        dy = ddy + (vy / len - ddy) * inf
        const norm = Math.hypot(dx, dy) || 1
        dx /= norm
        dy /= norm
        mag = torch ? 9.5 + 8.5 * Math.min(1, len / 600) : 10.2 + 4.8 * Math.min(1, len / 680)
        if (torch) {
          p.el.style.setProperty("--sg-glow", (Math.max(0, 1 - len / 360) * 0.95).toFixed(2))
        }
      } else if (torch) {
        p.el.style.removeProperty("--sg-glow")
      }
      p.tx = dx * mag
      p.ty = dy * mag
    }
    if (!aiming) {
      aiming = true
      rafId = requestAnimationFrame(frame)
    }
  }

  const measure = () => {
    collect()
    for (const p of pieces.values()) {
      if (!p.el.isConnected) {
        pieces.delete(p.el)
        continue
      }
      const box = p.el.getBoundingClientRect()
      p.cx = box.left + box.width / 2
      p.cy = box.top + box.height / 2
      p.visible = (box.width > 0 || box.height > 0) && box.bottom > -120 && box.top < window.innerHeight + 120
    }
    if (pointerX !== null) aim()
  }

  const scheduleMeasure = (delay = 140) => {
    window.clearTimeout(measureTimer)
    measureTimer = window.setTimeout(measure, delay)
  }

  let pending = false
  const onPointerMove = (e: PointerEvent) => {
    pointerX = e.clientX
    pointerY = e.clientY
    if (root.dataset.sgTorch === "on") {
      root.style.setProperty("--sg-fx", `${Math.round(e.clientX)}px`)
      root.style.setProperty("--sg-fy", `${Math.round(e.clientY)}px`)
    }
    if (reduce || pending) return
    pending = true
    requestAnimationFrame(() => {
      pending = false
      aim()
    })
  }

  const onPointerDown = (e: PointerEvent) => {
    onPointerMove(e)
    if (reduce) return
    const surface = (e.target as Element | null)?.closest<HTMLElement>(".sg--ripple")
    if (!surface || surface.matches(":disabled") || surface.getAttribute("aria-disabled") === "true") return
    const box = surface.getBoundingClientRect()
    const diameter = Math.max(64, Math.hypot(box.width, box.height) * 1.45)
    const dot = document.createElement("span")
    dot.className = "sg-ripple"
    dot.style.width = `${diameter}px`
    dot.style.height = `${diameter}px`
    dot.style.left = `${e.clientX - box.left}px`
    dot.style.top = `${e.clientY - box.top}px`
    surface.append(dot)
    dot.addEventListener("animationend", () => dot.remove(), { once: true })
    window.setTimeout(() => dot.remove(), 800)
    foley.glassTap()
  }

  const onLeave = () => {
    pointerX = null
    pointerY = null
    aim()
  }

  const onLayout = () => scheduleMeasure(80)

  const observer = new MutationObserver(() => scheduleMeasure(100))
  observer.observe(document.body, { childList: true, subtree: true })

  window.addEventListener("pointermove", onPointerMove, { passive: true })
  document.addEventListener("pointerdown", onPointerDown, { passive: true })
  document.documentElement.addEventListener("pointerleave", onLeave)
  window.addEventListener("scroll", onLayout, { passive: true })
  window.addEventListener("resize", onLayout)
  window.addEventListener("sg:mode", aim)
  window.addEventListener("sg:layout", onLayout)

  measure()
  aim()

  return () => {
    observer.disconnect()
    cancelAnimationFrame(rafId)
    window.clearTimeout(measureTimer)
    window.removeEventListener("pointermove", onPointerMove)
    document.removeEventListener("pointerdown", onPointerDown)
    document.documentElement.removeEventListener("pointerleave", onLeave)
    window.removeEventListener("scroll", onLayout)
    window.removeEventListener("resize", onLayout)
    window.removeEventListener("sg:mode", aim)
    window.removeEventListener("sg:layout", onLayout)
  }
}
