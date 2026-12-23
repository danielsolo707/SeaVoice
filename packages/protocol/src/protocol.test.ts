import { describe, expect, test } from "bun:test"
import { MAX_SUBTITLE_TEXT_CHARS, SubtitleEventSchema } from "./index.js"

describe("@seavoice/protocol subtitle schema", () => {
  test("accepts a normal subtitle event", () => {
    const ok = SubtitleEventSchema.safeParse({
      type: "upsert",
      id: 3,
      original: "Hello",
      translation: "سلام",
      lang: "fa",
      ts: 1234,
    })
    expect(ok.success).toBe(true)
  })

  test("rejects giant subtitle text that would hit the overlay renderer", () => {
    const giant = "x".repeat(200_000)
    expect(SubtitleEventSchema.safeParse({ type: "upsert", translation: giant }).success).toBe(false)
    expect(
      SubtitleEventSchema.safeParse({ type: "upsert", original: "y".repeat(MAX_SUBTITLE_TEXT_CHARS + 1) }).success,
    ).toBe(false)
    expect(
      SubtitleEventSchema.safeParse({ type: "upsert", translations: { fa: giant } }).success,
    ).toBe(false)
  })

  test("rejects negative ts, fractional/huge ids, and garbage lang", () => {
    expect(SubtitleEventSchema.safeParse({ type: "upsert", ts: -1 }).success).toBe(false)
    expect(SubtitleEventSchema.safeParse({ type: "upsert", id: 1.5 }).success).toBe(false)
    expect(SubtitleEventSchema.safeParse({ type: "upsert", lang: "../../etc/passwd".repeat(10) }).success).toBe(false)
  })
})
