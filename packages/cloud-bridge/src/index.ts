/**
 * Tier 3 One-Click Cloud GPU Compute Bridge.
 * Unifies:
 *  1) Google Colab Session Bridge (colab-mcp localhost WebSocket handshake pattern)
 *  2) Modal / RunPod Serverless Auto-Spinup with budget cap & auto-idle shutdown
 *  3) BYO Remote GPU Node (LAN / Tailscale / cloudflared)
 */

import type { CloudGpuBackend, CloudGpuStatus } from "@seavoice/protocol"

export interface CloudGpuConnectOptions {
  backend: CloudGpuBackend
  token?: string
  endpointUrl?: string
  gpuPreference?: "T4" | "L4" | "A10G" | "L40S" | "A100"
  budgetCapUsd?: number
  idleShutdownMinutes?: number
}

export interface RemoteJobPayload {
  kind: "asr" | "separate" | "tts" | "dub" | "lipsync" | "ocr"
  modelId: string
  params: Record<string, unknown>
}

export interface RemoteJobResult {
  jobId: string
  status: "completed" | "failed"
  outputs: Record<string, unknown>
  elapsedSec: number
  estimatedCostUsd: number
}

const GPU_HOURLY_USD: Record<string, number> = {
  T4: 0.0, // Free tier on Colab; ~$0.59/hr on Modal
  L4: 0.8,
  A10G: 1.1,
  L40S: 1.95,
  A100: 2.78,
}

export const COLAB_ALLOWED_ORIGINS = [
  "https://colab.research.google.com",
  "https://colab.google.com",
] as const

export function buildColabOneClickUrl(proxyPort: number, accessToken: string): string {
  const params = new URLSearchParams({
    seavoice_port: String(proxyPort),
    seavoice_token: accessToken,
    auto_boot: "1",
  })
  return `https://colab.research.google.com/notebooks/empty.ipynb#${params.toString()}`
}

export function validateColabOrigin(origin: string | null | undefined): boolean {
  if (!origin) return false
  return (COLAB_ALLOWED_ORIGINS as readonly string[]).includes(origin.trim().toLowerCase())
}

export class CloudGpuBridge {
  private status: CloudGpuStatus = {
    connected: false,
    idleShutdownMinutes: 10,
    budgetCapUsd: 5.0,
    spentUsd: 0,
    state: "disconnected",
  }
  private authToken = ""
  private lastActivityMs = 0
  private fetchImpl: typeof fetch

  constructor(fetchImpl: typeof fetch = fetch) {
    this.fetchImpl = fetchImpl
  }

  getStatus(): CloudGpuStatus {
    return { ...this.status }
  }

  async connect(opts: CloudGpuConnectOptions): Promise<CloudGpuStatus> {
    this.authToken = opts.token ?? ""
    const budgetCap = opts.budgetCapUsd ?? 5.0
    const idleMin = opts.idleShutdownMinutes ?? 10

    this.status = {
      connected: false,
      backend: opts.backend,
      budgetCapUsd: budgetCap,
      idleShutdownMinutes: idleMin,
      spentUsd: 0,
      state: "booting",
      message: `Connecting to ${opts.backend}...`,
    }

    if (opts.backend === "byo-node" || opts.backend === "modal" || opts.backend === "runpod") {
      if (!opts.endpointUrl) {
        throw new Error(`Endpoint URL is required for ${opts.backend}`)
      }
      const base = opts.endpointUrl.replace(/\/+$/, "")
      const t0 = performance.now()
      const resp = await this.fetchImpl(`${base}/health`, {
        headers: this.authHeaders(),
      })
      if (!resp.ok) {
        this.status = { ...this.status, state: "error", message: `Worker returned HTTP ${resp.status}` }
        throw new Error(`Cloud GPU healthcheck failed: HTTP ${resp.status}`)
      }
      const info = (await resp.json()) as {
        gpu_name?: string
        vram_total_mb?: number
        vram_free_mb?: number
      }
      this.lastActivityMs = Date.now()
      this.status = {
        connected: true,
        backend: opts.backend,
        gpuName: info.gpu_name ?? opts.gpuPreference ?? "Cloud GPU",
        vramTotalMb: info.vram_total_mb ?? 24576,
        vramFreeMb: info.vram_free_mb ?? 22000,
        endpointUrl: base,
        budgetCapUsd: budgetCap,
        idleShutdownMinutes: idleMin,
        spentUsd: 0,
        latencyMs: Math.round(performance.now() - t0),
        state: "ready",
        message: "Connected and ready",
      }
      return this.getStatus()
    }

    // Google Colab 1-click session handshake (local WS + bootstrapper)
    const token = opts.token || crypto.randomUUID().replace(/-/g, "")
    this.authToken = token
    const launchUrl = buildColabOneClickUrl(opts.endpointUrl ? Number(opts.endpointUrl) : 18790, token)
    this.status = {
      connected: false,
      backend: "colab-bridge",
      endpointUrl: launchUrl,
      budgetCapUsd: 0,
      idleShutdownMinutes: idleMin,
      spentUsd: 0,
      state: "authenticating",
      message: "Open Colab bridge handshake ready",
    }
    return this.getStatus()
  }

  async runJob(payload: RemoteJobPayload): Promise<RemoteJobResult> {
    if (!this.status.connected || !this.status.endpointUrl) {
      throw new Error("Cloud GPU is not connected")
    }
    if (this.status.budgetCapUsd > 0 && this.status.spentUsd >= this.status.budgetCapUsd) {
      throw new Error(
        `Cloud GPU budget cap reached ($${this.status.spentUsd.toFixed(2)} / $${this.status.budgetCapUsd.toFixed(2)})`,
      )
    }

    this.status.state = "busy"
    const t0 = performance.now()
    try {
      const resp = await this.fetchImpl(`${this.status.endpointUrl}/jobs`, {
        method: "POST",
        headers: {
          "Content-Type": "application/json",
          ...this.authHeaders(),
        },
        body: JSON.stringify(payload),
      })
      if (!resp.ok) {
        throw new Error(`Remote worker HTTP ${resp.status}`)
      }
      const data = (await resp.json()) as { job_id?: string; outputs?: Record<string, unknown> }
      const elapsedSec = (performance.now() - t0) / 1000
      const rate = this.status.backend === "colab-bridge" ? 0 : (GPU_HOURLY_USD[this.status.gpuName ?? "L40S"] ?? 1.5)
      const cost = (elapsedSec / 3600) * rate
      this.status.spentUsd = Number((this.status.spentUsd + cost).toFixed(6))
      this.lastActivityMs = Date.now()
      this.status.state = "ready"
      return {
        jobId: data.job_id ?? crypto.randomUUID(),
        status: "completed",
        outputs: data.outputs ?? {},
        elapsedSec,
        estimatedCostUsd: cost,
      }
    } catch (err) {
      this.status.state = "error"
      this.status.message = err instanceof Error ? err.message : String(err)
      throw err
    }
  }

  shouldAutoShutdown(nowMs = Date.now()): boolean {
    if (!this.status.connected || this.status.state === "busy") return false
    if (this.status.idleShutdownMinutes <= 0) return false
    return nowMs - this.lastActivityMs >= this.status.idleShutdownMinutes * 60_000
  }

  disconnect(): CloudGpuStatus {
    this.status = {
      connected: false,
      idleShutdownMinutes: this.status.idleShutdownMinutes,
      budgetCapUsd: this.status.budgetCapUsd,
      spentUsd: this.status.spentUsd,
      state: "disconnected",
      message: "Disconnected",
    }
    return this.getStatus()
  }

  private authHeaders(): Record<string, string> {
    return this.authToken ? { Authorization: `Bearer ${this.authToken}` } : {}
  }
}
