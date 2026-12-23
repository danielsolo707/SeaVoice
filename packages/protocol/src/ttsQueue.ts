// Smart bounded TTS playback queue & adaptive rate pacer.
// Prevents robotic mid-word cancellation while guaranteeing live voice never
// falls minutes behind subtitles, and supports source-audio ducking callbacks.

export interface TtsItem {
  id: number
  text: string
  lang: string
}

export interface TtsDriver {
  speak: (item: TtsItem, rate: number, onEnd: () => void) => void
  cancel: () => void
}

export interface TtsQueueOptions {
  maxPending?: number
  dedupeCap?: number
  onDuckChange?: (ducking: boolean) => void
}

/** Adaptive speed curve keeps dubbed speech caught up under fast dialogue. */
export function adaptiveTtsRate(pendingCount: number): number {
  if (pendingCount <= 0) return 1.0
  if (pendingCount === 1) return 1.12
  if (pendingCount === 2) return 1.24
  return 1.35
}

export class TtsQueue {
  private readonly maxPending: number
  private readonly dedupeCap: number
  private readonly onDuckChange?: (ducking: boolean) => void
  private readonly driver: TtsDriver
  private pending: TtsItem[] = []
  private seenOrder: string[] = []
  private seenSet = new Set<string>()
  private speaking = false
  private ducking = false
  private generation = 0
  public droppedCount = 0

  constructor(driver: TtsDriver, opts: TtsQueueOptions = {}) {
    this.driver = driver
    this.maxPending = Math.max(1, opts.maxPending ?? 3)
    this.dedupeCap = Math.max(16, opts.dedupeCap ?? 240)
    this.onDuckChange = opts.onDuckChange
  }

  get pendingLength(): number {
    return this.pending.length
  }

  get isSpeaking(): boolean {
    return this.speaking
  }

  enqueue(item: TtsItem): boolean {
    const text = item.text.trim()
    if (!text) return false
    const key = `${item.id}:${text}`
    if (this.seenSet.has(key)) return false
    this.seenSet.add(key)
    this.seenOrder.push(key)
    if (this.seenOrder.length > this.dedupeCap) {
      const oldest = this.seenOrder.shift()
      if (oldest) this.seenSet.delete(oldest)
    }

    if (this.pending.length >= this.maxPending) {
      // Drop oldest queued line instead of interrupting the active utterance mid-word.
      this.pending.shift()
      this.droppedCount++
    }
    this.pending.push({ ...item, text })
    if (!this.speaking) this.pump()
    return true
  }

  clear(): void {
    this.generation++
    this.pending = []
    this.speaking = false
    this.setDuck(false)
    this.driver.cancel()
  }

  resetHistory(): void {
    this.seenOrder = []
    this.seenSet.clear()
    this.clear()
  }

  private setDuck(next: boolean): void {
    if (this.ducking !== next) {
      this.ducking = next
      this.onDuckChange?.(next)
    }
  }

  private pump(): void {
    const next = this.pending.shift()
    if (!next) {
      this.speaking = false
      this.setDuck(false)
      return
    }
    const gen = this.generation
    this.speaking = true
    this.setDuck(true)
    const rate = adaptiveTtsRate(this.pending.length)
    let finished = false
    const done = () => {
      if (finished || gen !== this.generation) return
      finished = true
      this.pump()
    }
    this.driver.speak(next, rate, done)
  }
}
