import { describe, expect, test } from "bun:test"
import { adaptiveTtsRate, TtsQueue } from "./ttsQueue.js"

describe("TtsQueue (smart pacer & ducking)", () => {
  test("never chops active speech, drops oldest when backlog overflows, and scales rate", () => {
    const callbacks: Array<() => void> = []
    const spoken: Array<{ id: number; rate: number }> = []
    const duckEvents: boolean[] = []
    const q = new TtsQueue(
      {
        speak: (item, rate, onEnd) => {
          spoken.push({ id: item.id, rate })
          callbacks.push(onEnd)
        },
        cancel: () => {},
      },
      { maxPending: 3, onDuckChange: (d) => duckEvents.push(d) },
    )

    // Enqueue 1..6 while #1 is still speaking
    for (let i = 1; i <= 6; i++) q.enqueue({ id: i, text: `line ${i}`, lang: "en" })
    expect(spoken).toHaveLength(1)
    expect(spoken[0]).toEqual({ id: 1, rate: 1.0 })
    expect(q.pendingLength).toBe(3)
    expect(q.droppedCount).toBe(2) // dropped #2 and #3; kept #4, #5, #6
    expect(duckEvents).toEqual([true])

    // Drain remaining lines; rate accelerates with queue depth
    callbacks.shift()!()
    expect(spoken[1].id).toBe(4)
    expect(spoken[1].rate).toBe(1.24)
    callbacks.shift()!()
    expect(spoken[2].id).toBe(5)
    expect(spoken[2].rate).toBe(1.12)
    callbacks.shift()!()
    expect(spoken[3].id).toBe(6)
    expect(spoken[3].rate).toBe(1.0)
    callbacks.shift()!()
    expect(q.isSpeaking).toBe(false)
    expect(duckEvents).toEqual([true, false])
  })

  test("200-utterance burst stays bounded and deduplicates repeated cues", () => {
    let activeCb: (() => void) | null = null
    const duck: boolean[] = []
    const q = new TtsQueue(
      {
        speak: (_it, _r, done) => {
          activeCb = done
        },
        cancel: () => {
          activeCb = null
        },
      },
      { maxPending: 3, onDuckChange: (d) => duck.push(d) },
    )
    for (let i = 0; i < 200; i++) {
      q.enqueue({ id: i, text: `utterance ${i}`, lang: "fa" })
      q.enqueue({ id: i, text: `utterance ${i}`, lang: "fa" }) // dup ignored
    }
    expect(q.pendingLength).toBeLessThanOrEqual(3)
    expect(q.droppedCount).toBe(196)
    expect(adaptiveTtsRate(4)).toBe(1.35)
    q.clear()
    expect(q.isSpeaking).toBe(false)
    expect(duck[duck.length - 1]).toBe(false)
  })
})
