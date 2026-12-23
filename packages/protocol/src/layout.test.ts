import { describe, expect, test } from "bun:test"
import {
  MAX_CUE_DISPLAY_MS,
  MAX_CUE_LINE_CHARS,
  SILENCE_CLOSE_MS,
  closeStalePartials,
  cueDisplayMs,
  pruneExpiredCues,
  wrapCueText,
} from "./layout.js"

describe("cueDisplayMs", () => {
  test("short cues clear fast, long cues get reading time, cap holds", () => {
    expect(cueDisplayMs("hi")).toBe(3_000)
    expect(cueDisplayMs("x".repeat(40))).toBe(5_600)
    expect(cueDisplayMs("x".repeat(500))).toBe(MAX_CUE_DISPLAY_MS)
  })
})

describe("pruneExpiredCues (stuck-subtitle guard)", () => {
  const t0 = 1_000_000

  test("partial cue left open by 46s of silence is gone, not stuck", () => {
    const cues = [{ id: 1, partial: true, updated_at: t0, original: "你好", translation: "سلام" }]
    expect(pruneExpiredCues(cues, t0 + 46_000)).toEqual([])
  })

  test("partial cue closed by silence shows final form for its window", () => {
    const cues = [{ id: 1, partial: true, updated_at: t0, original: "你好世界", translation: "سلام دنیا" }]
    const closed = pruneExpiredCues(cues, t0 + SILENCE_CLOSE_MS + 100)
    expect(closed).toHaveLength(1)
    expect(closed[0].partial).toBe(false)
  })

  test("fresh partial and fresh final cues survive", () => {
    const cues = [
      { id: 1, partial: false, updated_at: t0, translation: "تمام شد" },
      { id: 2, partial: true, updated_at: t0 + 1_000, translation: "در حال" },
    ]
    expect(pruneExpiredCues(cues, t0 + 1_500)).toHaveLength(2)
  })

  test("finished cue expires after its reading window", () => {
    const cues = [{ id: 1, partial: false, updated_at: t0, translation: "کوتاه" }]
    expect(pruneExpiredCues(cues, t0 + cueDisplayMs("کوتاه") + 1)).toEqual([])
  })
})

describe("closeStalePartials (feed history is kept)", () => {
  test("stale partial finalizes, fresh partial and finals untouched", () => {
    const now = 100_000
    const cues = [
      { id: 1, partial: true, updated_at: now - SILENCE_CLOSE_MS - 1 },
      { id: 2, partial: true, updated_at: now - 100 },
      { id: 3, partial: false, updated_at: now - 60_000 },
    ]
    const out = closeStalePartials(cues, now)
    expect(out.map((c) => c.partial)).toEqual([false, true, false])
    expect(out).toHaveLength(3)
  })

  test("returns same array when nothing is stale", () => {
    const cues = [{ id: 1, partial: true, updated_at: 99_900 }]
    expect(closeStalePartials(cues, 100_000)).toBe(cues)
  })
})

describe("wrapCueText (wall-of-text guard)", () => {
  test("107-char Chinese cue becomes balanced lines within the cap", () => {
    const text = "黄".repeat(107)
    const lines = wrapCueText(text)
    expect(lines).toHaveLength(3)
    for (const line of lines) expect([...line].length).toBeLessThanOrEqual(MAX_CUE_LINE_CHARS)
    expect(lines.join("")).toBe(text)
  })

  test("prefers clause boundaries in Chinese", () => {
    const text = "只是夜裡不要歇手，歇了手還是動上，你老看客店裡都滿著，全是過不去河的人，他們都在等河面封凍以後再走過去"
    const lines = wrapCueText(text)
    expect(lines.length).toBeGreaterThan(1)
    for (const line of lines.slice(0, -1)) {
      expect([...line].length).toBeLessThanOrEqual(MAX_CUE_LINE_CHARS)
    }
    expect(lines.join("")).toBe(text)
  })

  test("wraps English on spaces without losing words", () => {
    const text =
      "And so my fellow Americans ask not what your country can do for you ask what you can do for your country today"
    const lines = wrapCueText(text)
    expect(lines.length).toBeGreaterThan(1)
    expect(lines.join(" ")).toBe(text)
    for (const line of lines.slice(0, -1)) expect(line.length).toBeLessThanOrEqual(MAX_CUE_LINE_CHARS)
  })

  test("short and empty text pass through", () => {
    expect(wrapCueText("سلام دنیا")).toEqual(["سلام دنیا"])
    expect(wrapCueText("   ")).toEqual([])
  })

  test("Persian long cue wraps within cap", () => {
    const text = "فقط شب‌ها نباید دست از کار کشید اگر دست بکشی باز هم یخ می‌بندد مهمان‌خانه‌ها همه پرند از آدم‌هایی که نمی‌توانند از رودخانه رد شوند"
    const lines = wrapCueText(text)
    expect(lines.length).toBeGreaterThan(1)
    for (const line of lines.slice(0, -1)) {
      expect([...line].length).toBeLessThanOrEqual(MAX_CUE_LINE_CHARS)
    }
  })

  test("preserves mixed RTL+LTR tokens, drops invisible-only text, and caps runaway walls", () => {
    const mixed = "نسخه v0.2.0 در تاریخ 2026/12/23 ساعت 23:30 روی پورت http://127.0.0.1:8787 اجرا شد و خطای HTTP 502 داد!"
    const wrapped = wrapCueText(mixed)
    expect(wrapped.join(" ").split(/\s+/)).toEqual(mixed.split(/\s+/))
    expect(wrapCueText("   \u200b\u200c\u200f   ")).toEqual([])
    const wall = wrapCueText("word ".repeat(2000))
    expect(wall.length).toBeLessThanOrEqual(3)
    expect(wall[wall.length - 1].length).toBeLessThanOrEqual(MAX_CUE_LINE_CHARS)
  })
})
