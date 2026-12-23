import { describe, expect, test } from "bun:test"
import { fetchModelsDevCatalog, LOCAL_MODEL_CATALOG, recommendModelsForHardware } from "./index.js"

describe("@seavoice/catalog", () => {
  test("covers all 6 local model categories with explicit license risk tags", () => {
    const categories = new Set(LOCAL_MODEL_CATALOG.map((m) => m.category))
    expect(categories).toEqual(new Set(["asr", "translation", "tts", "separation", "lipsync", "ocr"]))
    const omni = LOCAL_MODEL_CATALOG.find((m) => m.id === "omnivoice-gguf")
    expect(omni?.licenseRisk).toBe("non-commercial")
    const cosy = LOCAL_MODEL_CATALOG.find((m) => m.id === "cosyvoice-3")
    expect(cosy?.licenseRisk).toBe("commercial-safe")
  })

  test("recommends RTX 4070 8GB local models cleanly and marks LatentSync 1.6 for cloud GPU", () => {
    const rec = recommendModelsForHardware({ vramGb: 8, hasCuda: true, hasVulkan: true })
    expect(rec.asr.route).toBe("local")
    expect(rec.translation.route).toBe("local")
    expect(rec.tts.route).toBe("local")
    expect(rec.ocr.model.id).toBe("windows-native-ocr")
    const latent = LOCAL_MODEL_CATALOG.find((m) => m.id === "latentsync-1.6")
    expect(latent?.cloudGpuRecommended).toBe(true)
    expect(latent?.minVramGb).toBe(18)
  })

  test("parses models.dev JSON resiliently", async () => {
    const mockFetch: typeof fetch = (async () =>
      new Response(
        JSON.stringify({
          openai: {
            models: {
              "gpt-5-mini": {
                name: "GPT-5 Mini",
                cost: { input: 0.25, output: 2.0 },
                limit: { context: 400000 },
                modalities: { input: ["text", "image"], output: ["text"] },
                reasoning: true,
              },
            },
          },
        }),
        { status: 200 },
      )) as unknown as typeof fetch

    const models = await fetchModelsDevCatalog(mockFetch)
    expect(models.length).toBe(1)
    expect(models[0].providerId).toBe("openai")
    expect(models[0].reasoning).toBe(true)
  })
})

describe("stress-test robustness fixes", () => {
  test("NaN/missing/negative VRAM fails safe to cloud-gpu, never local heavy models", () => {
    for (const vramGb of [Number.NaN, -4, 0]) {
      const rec = recommendModelsForHardware({ vramGb, hasCuda: false, hasVulkan: false })
      expect(rec.asr.route).toBe("cloud-gpu")
      expect(rec.translation.route).toBe("cloud-gpu")
      expect(rec.tts.route).toBe("cloud-gpu")
      expect(rec.lipsync.route).toBe("cloud-gpu")
    }
  })

  test("models.dev null payload returns empty list instead of throwing", async () => {
    const mockFetch: typeof fetch = (async () => new Response("null", { status: 200 })) as unknown as typeof fetch
    expect(await fetchModelsDevCatalog(mockFetch)).toEqual([])
  })

  test("no catalog entry references deleted uv-gpu-worker runtime", () => {
    expect(LOCAL_MODEL_CATALOG.some((m) => (m.runtime as string) === "uv-gpu-worker")).toBe(false)
  })
})
