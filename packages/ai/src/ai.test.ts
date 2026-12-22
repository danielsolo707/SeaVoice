import { describe, expect, test } from "bun:test"
import {
  buildCleanHeaders,
  buildOpenAIChatBody,
  PROVIDER_REGISTRY,
  providersForModality,
  redactSecrets,
  SEAVOICE_USER_AGENT,
  translateText,
} from "./index.js"

describe("@seavoice/ai (OpenCode-ported multi-provider engine)", () => {
  test("registers 35+ cloud providers covering text, transcription, speech, and vision", () => {
    expect(PROVIDER_REGISTRY.length).toBeGreaterThanOrEqual(35)
    expect(providersForModality("text").length).toBeGreaterThanOrEqual(25)
    expect(providersForModality("transcription").map((p) => p.id)).toContain("deepgram")
    expect(providersForModality("speech").map((p) => p.id)).toContain("elevenlabs")
  })

  test("strips X-Stainless-* headers and sets clean SeaVoice User-Agent (#59)", () => {
    const h = buildCleanHeaders({
      providerId: "deepseek",
      apiKey: "sk-secret1234567890abcd",
      extraHeaders: { "X-Stainless-OS": "Windows", "x-stainless-lang": "ts" },
    })
    expect(h["User-Agent"]).toBe(SEAVOICE_USER_AGENT)
    expect(Object.keys(h).some((k) => k.toLowerCase().startsWith("x-stainless"))).toBe(false)
  })

  test("shapes GPT-5 mini body with max_completion_tokens, minimal reasoning, no temperature", () => {
    const body = buildOpenAIChatBody({
      model: "gpt-5-mini",
      messages: [{ role: "user", content: "Hello" }],
      temperature: 0.3,
    })
    expect(body.max_completion_tokens).toBe(512)
    expect(body.max_tokens).toBeUndefined()
    expect(body.reasoning_effort).toBe("minimal")
    expect(body.temperature).toBeUndefined()
  })

  test("redacts API keys, Bearer tokens, and URL credentials", () => {
    const out = redactSecrets("err sk-proj-AbCdEf1234567890 Bearer tok_987654321 http://u:pass@host:80")
    expect(out).not.toContain("AbCdEf1234567890")
    expect(out).not.toContain("tok_987654321")
    expect(out).not.toContain("pass")
  })

  test("falls back seamlessly to secondary provider on primary HTTP error", async () => {
    let calls = 0
    const mockFetch: typeof fetch = (async (input: RequestInfo | URL) => {
      calls++
      const url = String(input)
      if (url.includes("deepseek")) {
        return new Response("rate limit", { status: 429 })
      }
      return new Response(
        JSON.stringify({
          choices: [{ message: { content: "سلام دنیا" } }],
          usage: { prompt_tokens: 12, completion_tokens: 4 },
        }),
        { status: 200, headers: { "Content-Type": "application/json" } },
      )
    }) as typeof fetch

    const res = await translateText({
      text: "Hello world",
      sourceLang: "en",
      targetLang: "fa",
      model: "deepseek-flash",
      credentials: { providerId: "deepseek", apiKey: "sk-1111111111111111" },
      fallback: {
        model: "gemini-2.5-flash",
        credentials: { providerId: "google", apiKey: "sk-2222222222222222" },
      },
      threePassMode: "cinematic-3pass",
      maxDurationSec: 2.5,
      fetchImpl: mockFetch,
    })
    expect(calls).toBe(2)
    expect(res.usedFallback).toBe(true)
    expect(res.providerId).toBe("google")
    expect(res.text).toBe("سلام دنیا")
  })
})
