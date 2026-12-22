import { describe, expect, test } from "bun:test"
import { buildColabOneClickUrl, CloudGpuBridge, validateColabOrigin } from "./index.js"

describe("@seavoice/cloud-bridge (Tier 3 One-Click Cloud GPU)", () => {
  test("validates strict Colab origins and constructs handshake URL", () => {
    expect(validateColabOrigin("https://colab.research.google.com")).toBe(true)
    expect(validateColabOrigin("https://evil.example.com")).toBe(false)
    const url = buildColabOneClickUrl(18790, "tok_abc")
    expect(url).toContain("seavoice_port=18790")
    expect(url).toContain("seavoice_token=tok_abc")
  })

  test("connects to remote GPU worker, runs LatentSync job, tracks cost, and enforces auto-shutdown", async () => {
    const mockFetch: typeof fetch = (async (input: RequestInfo | URL) => {
      const url = String(input)
      if (url.endsWith("/health")) {
        return new Response(
          JSON.stringify({ gpu_name: "L40S", vram_total_mb: 49152, vram_free_mb: 46000 }),
          { status: 200 },
        )
      }
      if (url.endsWith("/jobs")) {
        return new Response(
          JSON.stringify({ job_id: "job-001", outputs: { video_path: "synced.mp4" } }),
          { status: 200 },
        )
      }
      return new Response("not found", { status: 404 })
    }) as typeof fetch

    const bridge = new CloudGpuBridge(mockFetch)
    const st = await bridge.connect({
      backend: "modal",
      endpointUrl: "https://worker.modal.run",
      token: "modal-tok",
      budgetCapUsd: 2.0,
      idleShutdownMinutes: 5,
    })
    expect(st.connected).toBe(true)
    expect(st.gpuName).toBe("L40S")

    const res = await bridge.runJob({
      kind: "lipsync",
      modelId: "latentsync-1.6",
      params: { fps: 25 },
    })
    expect(res.status).toBe("completed")
    expect(res.outputs.video_path).toBe("synced.mp4")

    expect(bridge.shouldAutoShutdown(Date.now() + 2 * 60_000)).toBe(false)
    expect(bridge.shouldAutoShutdown(Date.now() + 6 * 60_000)).toBe(true)
  })
})
