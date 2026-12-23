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

let bakedGrainUrl: string | null = null
let grainBakeStarted = false

function extractCssUrl(raw: string): string | null {
  const m = raw.trim().match(/^url\(\s*(?:"([^"]*)"|'([^']*)'|([^)]*))\s*\)$/i)
  return m ? (m[1] ?? m[2] ?? m[3] ?? null) : null
}

function loadImage(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const img = new Image()
    img.decoding = "async"
    img.onload = () => resolve(img)
    img.onerror = () => reject(new Error("grain load failed"))
    img.src = src
  })
}

/**
 * Pre-bake the 3 stacked procedural SVG feTurbulence frost layers into one
 * static 520×520 PNG tile (260 divides 520 exactly, so tiling w & d 2×2 over m
 * matches CSS painter's order pixel-for-pixel with zero ongoing filter cost).
 */
function ensureBakedGrainTexture(): void {
  if (typeof window === "undefined" || typeof document === "undefined") return
  const root = document.documentElement
  const applyBaked = (url: string) => {
    root.style.setProperty("--sg-grain-w", `url("${url}")`)
    root.style.setProperty("--sg-grain-d", "none")
    root.style.setProperty("--sg-grain-m", "none")
  }
  if (bakedGrainUrl) {
    applyBaked(bakedGrainUrl)
    return
  }
  if (grainBakeStarted) return
  grainBakeStarted = true

  const styles = getComputedStyle(root)
  const wUrl = extractCssUrl(styles.getPropertyValue("--sg-grain-w"))
  const dUrl = extractCssUrl(styles.getPropertyValue("--sg-grain-d"))
  const mUrl = extractCssUrl(styles.getPropertyValue("--sg-grain-m"))
  if (!wUrl || !dUrl || !mUrl || !wUrl.includes("feTurbulence")) return

  window.setTimeout(() => {
    Promise.all([loadImage(mUrl), loadImage(dUrl), loadImage(wUrl)])
      .then(([imgM, imgD, imgW]) => {
        const canvas = document.createElement("canvas")
        canvas.width = 520
        canvas.height = 520
        const ctx = canvas.getContext("2d")
        if (!ctx) return
        // CSS background-image order: first layer (w) on top, last (m) on bottom
        ctx.drawImage(imgM, 0, 0, 520, 520)
        for (const ox of [0, 260]) {
          for (const oy of [0, 260]) {
            ctx.drawImage(imgD, ox, oy, 260, 260)
          }
        }
        for (const ox of [0, 260]) {
          for (const oy of [0, 260]) {
            ctx.drawImage(imgW, ox, oy, 260, 260)
          }
        }
        if (typeof canvas.toBlob === "function") {
          canvas.toBlob((blob) => {
            if (!blob) return
            bakedGrainUrl = URL.createObjectURL(blob)
            applyBaked(bakedGrainUrl)
          }, "image/png")
        } else {
          bakedGrainUrl = canvas.toDataURL("image/png")
          applyBaked(bakedGrainUrl)
        }
      })
      .catch(() => {
        grainBakeStarted = false
      })
  }, 16)
}

/** Single directional light source tracking cursor across all `.sg` surfaces + pointer ripples. */
export function initSeaGlassRuntime(): () => void {
  if (typeof window === "undefined") return () => {}

  ensureBakedGrainTexture()

  type Piece = {
    el: HTMLElement
    cx: number
    cy: number
    sx: number
    sy: number
    tx: number
    ty: number
    wsx: number
    wsy: number
    visible: boolean
  }
  const pieces = new Map<HTMLElement, Piece>()
  const root = document.documentElement
  const reduce = prefersReducedMotion()
  const MIN_FRAME_MS = 33
  const STEP_SNAP = 0.22

  let pointerX: number | null = null
  let pointerY: number | null = null
  let aiming = false
  let measureTimer = 0
  let rafId = 0
  let lastFrameMs = 0

  const shouldTrack = (el: HTMLElement) =>
    !el.classList.contains("sg--still") && !el.classList.contains("sv-badge")

  const io =
    typeof IntersectionObserver !== "undefined"
      ? new IntersectionObserver(
          (entries) => {
            for (const entry of entries) {
              const p = pieces.get(entry.target as HTMLElement)
              if (!p) continue
              p.visible = entry.isIntersecting
              if (p.visible) {
                const box = entry.boundingClientRect
                p.cx = box.left + box.width / 2
                p.cy = box.top + box.height / 2
              }
            }
          },
          { rootMargin: "120px" },
        )
      : null

  const registerEl = (el: HTMLElement): boolean => {
    if (!shouldTrack(el) || pieces.has(el)) return false
    const box = el.getBoundingClientRect()
    const visible =
      (box.width > 0 || box.height > 0) &&
      box.bottom > -120 &&
      box.top < window.innerHeight + 120
    pieces.set(el, {
      el,
      cx: box.left + box.width / 2,
      cy: box.top + box.height / 2,
      sx: 6,
      sy: 10,
      tx: 6,
      ty: 10,
      wsx: Number.NaN,
      wsy: Number.NaN,
      visible,
    })
    io?.observe(el)
    return true
  }

  const collect = () => {
    document.querySelectorAll<HTMLElement>(".sg").forEach((el) => {
      registerEl(el)
    })
  }

  const defaults = (): [number, number] => (root.dataset.sgMode === "dusk" ? [0.18, 0.98] : [0.51, 0.86])

  const quantize = (v: number) => Math.round(v * 4) / 4

  const frame = (nowMs: number) => {
    if (document.hidden) {
      aiming = false
      rafId = 0
      return
    }
    if (nowMs - lastFrameMs < MIN_FRAME_MS) {
      rafId = requestAnimationFrame(frame)
      return
    }
    lastFrameMs = nowMs

    let moving = false
    for (const p of pieces.values()) {
      if (!p.visible) continue
      const dx = p.tx - p.sx
      const dy = p.ty - p.sy
      if (Math.abs(dx) <= STEP_SNAP && Math.abs(dy) <= STEP_SNAP) {
        p.sx = p.tx
        p.sy = p.ty
      } else {
        p.sx += dx * 0.28
        p.sy += dy * 0.28
        moving = true
      }
      const qx = quantize(p.sx)
      const qy = quantize(p.sy)
      if (qx !== p.wsx) {
        p.wsx = qx
        p.el.style.setProperty("--sg-sx", String(qx))
      }
      if (qy !== p.wsy) {
        p.wsy = qy
        p.el.style.setProperty("--sg-sy", String(qy))
      }
    }
    aiming = moving
    if (moving) rafId = requestAnimationFrame(frame)
    else rafId = 0
  }

  const aim = () => {
    if (reduce || document.hidden) return
    const [ddx, ddy] = defaults()
    const torch = root.dataset.sgTorch === "on"
    let anyChange = false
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
      const nextTx = dx * mag
      const nextTy = dy * mag
      if (Math.abs(nextTx - p.tx) > STEP_SNAP || Math.abs(nextTy - p.ty) > STEP_SNAP) {
        p.tx = nextTx
        p.ty = nextTy
        anyChange = true
      } else if (Math.abs(nextTx - p.sx) > STEP_SNAP || Math.abs(nextTy - p.sy) > STEP_SNAP) {
        anyChange = true
      }
    }
    if (anyChange && !aiming) {
      aiming = true
      rafId = requestAnimationFrame(frame)
    }
  }

  const measure = () => {
    for (const [el, p] of pieces) {
      if (!el.isConnected) {
        io?.unobserve(el)
        pieces.delete(el)
        continue
      }
      const box = el.getBoundingClientRect()
      p.cx = box.left + box.width / 2
      p.cy = box.top + box.height / 2
      if (!io) {
        p.visible =
          (box.width > 0 || box.height > 0) &&
          box.bottom > -120 &&
          box.top < window.innerHeight + 120
      }
    }
    collect()
    if (pointerX !== null) aim()
  }

  const scheduleMeasure = (delay = 140) => {
    window.clearTimeout(measureTimer)
    measureTimer = window.setTimeout(measure, delay)
  }

  let pending = false
  const onPointerMove = (e: PointerEvent) => {
    if (document.hidden) return
    const torch = root.dataset.sgTorch === "on"
    // Ambient directional light stays at the authentic room vector (--sg-sx / --sg-sy in CSS)
    // to avoid repainting 8-layer box-shadows across every .sg surface on every cursor pixel.
    // Full real-time light aiming runs whenever interactive Torch mode is explicitly enabled.
    if (!torch) return
    pointerX = e.clientX
    pointerY = e.clientY
    root.style.setProperty("--sg-fx", `${Math.round(e.clientX)}px`)
    root.style.setProperty("--sg-fy", `${Math.round(e.clientY)}px`)
    if (reduce || pending) return
    pending = true
    requestAnimationFrame(() => {
      pending = false
      aim()
    })
  }

  const onPointerDown = (e: PointerEvent) => {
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
    if (root.dataset.sgTorch !== "on") return
    pointerX = null
    pointerY = null
    aim()
  }

  const onLayout = () => {
    if (root.dataset.sgTorch !== "on") return
    scheduleMeasure(120)
  }

  const onVisibility = () => {
    if (document.hidden && rafId) {
      cancelAnimationFrame(rafId)
      rafId = 0
      aiming = false
    } else if (!document.hidden && root.dataset.sgTorch === "on") {
      scheduleMeasure(80)
    }
  }

  const hasGlassNode = (nodes: NodeList): boolean => {
    for (let i = 0; i < nodes.length; i++) {
      const node = nodes[i]
      if (node.nodeType !== 1) continue
      const el = node as HTMLElement
      if (el.classList.contains("sg-ripple")) continue
      if (el.classList.contains("sg") || el.querySelector(".sg") !== null) return true
    }
    return false
  }

  const observer = new MutationObserver((mutations) => {
    if (root.dataset.sgTorch !== "on") return
    for (let i = 0; i < mutations.length; i++) {
      const m = mutations[i]
      if (hasGlassNode(m.addedNodes) || hasGlassNode(m.removedNodes)) {
        scheduleMeasure(100)
        return
      }
    }
  })
  observer.observe(document.body, { childList: true, subtree: true })

  window.addEventListener("pointermove", onPointerMove, { passive: true })
  document.addEventListener("pointerdown", onPointerDown, { passive: true })
  document.documentElement.addEventListener("pointerleave", onLeave)
  document.addEventListener("visibilitychange", onVisibility)
  const onMode = () => {
    if (root.dataset.sgTorch === "on") aim()
  }

  window.addEventListener("scroll", onLayout, { passive: true })
  window.addEventListener("resize", onLayout)
  window.addEventListener("sg:mode", onMode)
  window.addEventListener("sg:layout", onLayout)

  if (root.dataset.sgTorch === "on") {
    measure()
    aim()
  }

  return () => {
    observer.disconnect()
    io?.disconnect()
    if (rafId) cancelAnimationFrame(rafId)
    window.clearTimeout(measureTimer)
    window.removeEventListener("pointermove", onPointerMove)
    document.removeEventListener("pointerdown", onPointerDown)
    document.documentElement.removeEventListener("pointerleave", onLeave)
    document.removeEventListener("visibilitychange", onVisibility)
    window.removeEventListener("scroll", onLayout)
    window.removeEventListener("resize", onLayout)
    window.removeEventListener("sg:mode", onMode)
    window.removeEventListener("sg:layout", onLayout)
  }
}
