import { createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { PROVIDER_REGISTRY } from "@seavoice/ai"
import { fetchModelsDevCatalog, LOCAL_MODEL_CATALOG, recommendModelsForHardware } from "@seavoice/catalog"
import { buildColabOneClickUrl } from "@seavoice/cloud-bridge"
import type { CloudGpuBackend, ComputeTier, ModelCategory } from "@seavoice/protocol"
import {
  DAEMON_BASE,
  daemon,
  type ColabBootstrap,
  type DownloadProgress,
  type HardwareInfo,
  type WorkerStatus,
} from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  activeTier: ComputeTier
  setActiveTier: (tier: ComputeTier) => void
  onToast: (msg: string) => void
}

export function ComputeHubWorkspace(props: Props) {
  const [catFilter, setCatFilter] = createSignal<ModelCategory | "all">("all")
  const [providerQuery, setProviderQuery] = createSignal("")
  const [connectedProviders, setConnectedProviders] = createSignal<Record<string, boolean>>({})
  const [editingProvider, setEditingProvider] = createSignal<string | null>(null)
  const [apiKeyInput, setApiKeyInput] = createSignal("")
  const [baseUrlInput, setBaseUrlInput] = createSignal("")
  const [modelInput, setModelInput] = createSignal("")
  const [modelsDevCount, setModelsDevCount] = createSignal<number | null>(null)
  const [installedMap, setInstalledMap] = createSignal<Record<string, boolean>>({})
  const [dlProgress, setDlProgress] = createSignal<Record<string, DownloadProgress>>({})
  const [hw, setHw] = createSignal<HardwareInfo>({
    gpu_name: "Detecting GPU...",
    vram_total_mb: 8192,
    vram_free_mb: 7400,
    has_cuda: true,
    has_vulkan: true,
    recommended_quant: "Q8_0",
    lan_ip: "127.0.0.1",
  })

  const [gpuBackend, setGpuBackend] = createSignal<CloudGpuBackend>("colab-bridge")
  const [gpuConnected, setGpuConnected] = createSignal(false)
  const [gpuEndpoint, setGpuEndpoint] = createSignal("")
  const [gpuToken, setGpuToken] = createSignal("")
  const [budgetCap, setBudgetCap] = createSignal(5.0)
  const [idleMin, setIdleMin] = createSignal(10)
  const [workerStat, setWorkerStat] = createSignal<WorkerStatus | null>(null)
  const [llmRunning, setLlmRunning] = createSignal(false)
  const [workerBusy, setWorkerBusy] = createSignal(false)
  const [colabInfo, setColabInfo] = createSignal<ColabBootstrap | null>(null)

  const refreshWorker = async () => {
    const [st, llm] = await Promise.all([daemon.workerStatus(), daemon.llmStatus()])
    if (llm) setLlmRunning(llm.running)
    if (st) {
      setWorkerStat(st)
      if (st.backend !== "local" && st.reachable) {
        setGpuConnected(true)
        setGpuEndpoint(st.endpoint_url)
      }
    }
  }

  onMount(async () => {
    const [hwInfo, vaultRes, catRes, wStat] = await Promise.all([
      daemon.hardware(),
      daemon.vaultList(),
      daemon.modelsCatalog(),
      daemon.workerStatus(),
    ])
    if (hwInfo) setHw(hwInfo)
    if (wStat) {
      setWorkerStat(wStat)
      if (wStat.backend !== "local" && wStat.reachable) {
        setGpuConnected(true)
        setGpuEndpoint(wStat.endpoint_url)
      }
    }
    if (vaultRes?.connected) {
      const map: Record<string, boolean> = {}
      for (const id of vaultRes.connected) map[id] = true
      setConnectedProviders(map)
    }
    if (catRes?.models) {
      const inst: Record<string, boolean> = {}
      for (const m of catRes.models) inst[m.id] = m.installed
      setInstalledMap(inst)
    }
    try {
      const es = new EventSource(`${DAEMON_BASE}/api/models/progress`)
      es.onmessage = (ev) => {
        const prog = JSON.parse(ev.data) as DownloadProgress
        setDlProgress((prev) => ({ ...prev, [prog.model_id]: prog }))
        if (prog.stage === "installed") {
          setInstalledMap((prev) => ({ ...prev, [prog.model_id]: true }))
          props.onToast(`${prog.model_id} installed & SHA-256 verified!`)
        }
      }
      onCleanup(() => es.close())
    } catch {
      /* daemon optional */
    }
  })

  const hwRec = () =>
    recommendModelsForHardware({
      vramGb: Math.max(2, hw().vram_total_mb / 1024),
      hasCuda: hw().has_cuda,
      hasVulkan: hw().has_vulkan,
    })

  const filteredLocal = () =>
    LOCAL_MODEL_CATALOG.filter((m) => catFilter() === "all" || m.category === catFilter())

  const filteredProviders = () => {
    const q = providerQuery().trim().toLowerCase()
    return PROVIDER_REGISTRY.filter(
      (p) =>
        !q ||
        p.name.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        p.modalities.some((m) => m.includes(q)),
    )
  }

  const openConnectEditor = (providerId: string) => {
    const def = PROVIDER_REGISTRY.find((p) => p.id === providerId)
    setEditingProvider(providerId)
    setApiKeyInput("")
    setBaseUrlInput(def?.baseUrl ?? "")
    setModelInput(def?.defaultModels.text ?? "")
  }

  const saveProviderToVault = async () => {
    const pid = editingProvider()
    if (!pid) return
    const res = await daemon.vaultConnect({
      provider_id: pid,
      api_key: apiKeyInput().trim(),
      base_url: baseUrlInput().trim() || undefined,
      default_model: modelInput().trim() || undefined,
    })
    if (res.ok) {
      setConnectedProviders((prev) => ({ ...prev, [pid]: true }))
      setEditingProvider(null)
      setApiKeyInput("")
      props.onToast(`Saved ${pid} encrypted in Windows DPAPI Vault`)
    } else {
      props.onToast(res.data?.error ?? "Start SeaVoice daemon to store keys in DPAPI Vault")
    }
  }

  const testProvider = async (pid: string) => {
    const res = await daemon.translate({
      provider_id: pid,
      model: modelInput().trim() || undefined,
      text: "Hello SeaVoice!",
      source_lang: "en",
      target_lang: "fa",
    })
    if (res.ok && res.data?.translation) {
      props.onToast(`${pid} OK → ${res.data.translation}`)
    } else {
      props.onToast(`${pid} test failed: ${res.data?.error ?? "daemon offline"}`)
    }
  }

  const syncModelsDev = async () => {
    try {
      const models = await fetchModelsDevCatalog()
      setModelsDevCount(models.length)
      props.onToast(`Synced ${models.length} live cloud models from models.dev`)
    } catch (e) {
      props.onToast(`models.dev sync failed: ${e instanceof Error ? e.message : String(e)}`)
    }
  }

  return (
    <div class="sv-main">
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("hub_title")}</h2>
            <p class="sv-muted">
              Mix per-stage freely: Local Vulkan ASR + OpenCode DPAPI Cloud APIs + Tier-3 Cloud GPU for LatentSync 1.6.
            </p>
          </div>
          <div class="sv-row" role="radiogroup" aria-label="Compute Tier">
            {(
              [
                ["local", props.t("tier_local"), "mint"],
                ["cloud-api", props.t("tier_cloud_api"), "blue"],
                ["cloud-gpu", props.t("tier_cloud_gpu"), "magenta"],
              ] as const
            ).map(([id, label, slot]) => (
              <button
                type="button"
                role="radio"
                aria-checked={props.activeTier === id}
                class={`${glassClass(props.activeTier === id ? slot : "white", { button: true, ripple: true })} g-btn`}
                onClick={() => props.setActiveTier(id)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      </section>

      {/* TIER 1: 6-CATEGORY LOCAL MODEL HUB */}
      <Show when={props.activeTier === "local"}>
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <div>
              <h3 class="sv-panel__title">Tier 1 · 100% Local Model Hub (6 Categories)</h3>
              <p class="sv-muted">{props.t("hub_local_desc")}</p>
            </div>
            <div class="sv-row">
              <span class={`${glassClass("teal", { still: true })} sv-badge`}>
                {hw().gpu_name} · {(hw().vram_total_mb / 1024).toFixed(1)} GB VRAM · Quant: {hw().recommended_quant}
              </span>
              <span class={`${glassClass(workerStat()?.reachable ? "green" : "gray", { still: true })} sv-badge`}>
                {workerStat()?.reachable
                  ? `CUDA Worker Live · ${workerStat()?.health?.gpu_name ?? "GPU"} (${workerStat()?.health?.asr_backends?.join(", ") || "ready"})`
                  : "Local GPU Worker: Stopped"}
              </span>
              <button
                type="button"
                disabled={workerBusy()}
                class={`${glassClass(workerStat()?.local_running ? "coral" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={async () => {
                  setWorkerBusy(true)
                  try {
                    if (workerStat()?.local_running) {
                      await daemon.workerStop()
                      props.onToast("Local CUDA GPU Worker stopped cleanly (Win32 Job-Object)")
                    } else {
                      const r = await daemon.workerStart()
                      props.onToast(
                        r.ok && r.data?.ok
                          ? `Local CUDA Worker started on ${r.data.endpoint_url} (${r.data.health?.gpu_name ?? "ready"})`
                          : (r.data?.error ?? "Failed to start local GPU worker"),
                      )
                    }
                    await refreshWorker()
                  } finally {
                    setWorkerBusy(false)
                  }
                }}
              >
                {workerBusy()
                  ? "Working..."
                  : workerStat()?.local_running
                    ? props.t("hub_stop_worker")
                    : props.t("hub_start_worker")}
              </button>
            </div>
          </div>

          {/* 1-Click Local Runtime & Heavy Neural Weights Installer */}
          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={async () => {
                const r = await daemon.installRuntime("llama-server")
                props.onToast(r.ok ? "Downloading official llama-server Vulkan binary (watch SSE progress)..." : (r.data?.error ?? "Daemon offline"))
              }}
            >
              {props.t("hub_install_llama")}
            </button>
            <button
              type="button"
              class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={async () => {
                const r = await daemon.installRuntime("htdemucs-weights")
                props.onToast(r.ok ? "Downloading HTDemucs separation weights..." : (r.data?.error ?? "Daemon offline"))
              }}
            >
              {props.t("hub_install_demucs")}
            </button>
            <button
              type="button"
              class={`${glassClass("magenta", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={async () => {
                const r = await daemon.installRuntime("musetalk-weights")
                props.onToast(r.ok ? "Started MuseTalk 1.5 weights installer in background..." : (r.data?.error ?? "MuseTalk repo not found"))
              }}
            >
              {props.t("hub_install_musetalk")}
            </button>
          </div>

          <div class="sv-row">
            <For each={["all", "asr", "translation", "tts", "separation", "lipsync", "ocr"] as const}>
              {(cat) => (
                <button
                  type="button"
                  class={`${glassClass(catFilter() === cat ? "mint" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
                  aria-pressed={catFilter() === cat}
                  onClick={() => setCatFilter(cat)}
                >
                  {cat.toUpperCase()}
                </button>
              )}
            </For>
          </div>

          <div class="sv-grid-3">
            <For each={filteredLocal()}>
              {(m) => (
                <article class={`${glassClass("gray", { still: true })} sv-item-card`}>
                  <div class="sv-row sv-space">
                    <strong>{m.name}</strong>
                    <span class={`${glassClass("blue", { still: true })} sv-badge`}>{m.category.toUpperCase()}</span>
                  </div>
                  <p class="sv-muted">{m.summary}</p>
                  <div class="sv-row">
                    <span class={`${glassClass("white", { still: true })} sv-badge`}>
                      {m.sizeGb > 0 ? `${m.sizeGb} GB` : "Built-in"} · {m.runtime}
                    </span>
                    <span
                      class={`${glassClass(
                        m.licenseRisk === "commercial-safe"
                          ? "green"
                          : m.licenseRisk === "non-commercial"
                            ? "amber"
                            : "coral",
                        { still: true },
                      )} sv-badge`}
                    >
                      {m.license}
                    </span>
                    <Show when={m.cloudGpuRecommended}>
                      <span class={`${glassClass("magenta", { still: true })} sv-badge`}>Cloud GPU (18GB+)</span>
                    </Show>
                    <Show when={hwRec()[m.category].model.id === m.id}>
                      <span class={`${glassClass("mint", { still: true })} sv-badge`}>Best Fit</span>
                    </Show>
                  </div>
                  <Show when={dlProgress()[m.id] && dlProgress()[m.id].stage === "downloading"}>
                    <div>
                      <div class="sv-row sv-space">
                        <span class="sv-muted">{dlProgress()[m.id].message}</span>
                        <span class="sv-mono">{dlProgress()[m.id].percent.toFixed(1)}%</span>
                      </div>
                      <div class="sv-meter">
                        <div class="sv-meter__fill" style={{ width: `${dlProgress()[m.id].percent}%` }} />
                      </div>
                    </div>
                  </Show>
                  <div class="sv-row">
                    <Show
                      when={dlProgress()[m.id]?.stage === "downloading"}
                      fallback={
                        <button
                          type="button"
                          class={`${glassClass(installedMap()[m.id] || m.sizeGb === 0 ? "green" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={async () => {
                            if (m.sizeGb === 0) {
                              props.onToast(`${m.name} is built into Windows — ready immediately!`)
                              return
                            }
                            const r = await daemon.modelDownload(m.id)
                            props.onToast(
                              r.ok
                                ? `Started resumable SHA-256 download for ${m.name}`
                                : (r.data?.error ?? "Start SeaVoice daemon to download models"),
                            )
                          }}
                        >
                          {m.sizeGb === 0 ? "Built-in Ready" : installedMap()[m.id] ? "Installed ✓" : "Download & Verify"}
                        </button>
                      }
                    >
                      <button
                        type="button"
                        class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={async () => {
                          await daemon.modelCancel(m.id)
                          props.onToast(`Cancelled ${m.name} download`)
                        }}
                      >
                        Cancel Download
                      </button>
                    </Show>
                    <Show when={installedMap()[m.id] && m.runtime === "llama-server"}>
                      <button
                        type="button"
                        class={`${glassClass(llmRunning() ? "coral" : "blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={async () => {
                          if (llmRunning()) {
                            await daemon.llmStop()
                            setLlmRunning(false)
                            props.onToast("Local llama-server stopped")
                          } else {
                            const r = await daemon.llmStart(m.id)
                            if (r.ok && r.data?.ok) {
                              setLlmRunning(true)
                              props.onToast(`llama-server running ${m.name} at ${r.data.base_url}`)
                            } else {
                              props.onToast(r.data?.error ?? "Place llama-server.exe in %LOCALAPPDATA%\\SeaVoice\\bin\\")
                            }
                          }
                        }}
                      >
                        {llmRunning() ? "Stop llama-server" : "Launch llama-server"}
                      </button>
                    </Show>
                  </div>
                </article>
              )}
            </For>
          </div>
        </section>
      </Show>

      {/* TIER 2: OPENCODE 35+ CLOUD PROVIDERS WITH REAL DPAPI VAULT */}
      <Show when={props.activeTier === "cloud-api"}>
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <div>
              <h3 class="sv-panel__title">Tier 2 · OpenCode Multi-Provider Cloud ({PROVIDER_REGISTRY.length} Providers)</h3>
              <p class="sv-muted">{props.t("hub_api_desc")}</p>
            </div>
            <div class="sv-row">
              <Show when={modelsDevCount() !== null}>
                <span class={`${glassClass("green", { still: true })} sv-badge`}>{modelsDevCount()} models.dev synced</span>
              </Show>
              <button
                type="button"
                class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={syncModelsDev}
              >
                Sync models.dev
              </button>
            </div>
          </div>

          <Show when={editingProvider()}>
            {(pid) => (
              <div class={`${glassClass("mint-track")} sv-panel`}>
                <div class="sv-panel__head">
                  <strong>Connect {pid()} (Encrypted via Windows DPAPI Vault)</strong>
                  <button
                    type="button"
                    class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => setEditingProvider(null)}
                  >
                    Cancel
                  </button>
                </div>
                <div class="sv-row">
                  <div class="sv-field">
                    <label for="v-key">API Key (Stored Encrypted at Rest)</label>
                    <input
                      id="v-key"
                      type="password"
                      class="sv-input sv-mono"
                      placeholder="sk-..."
                      value={apiKeyInput()}
                      onInput={(e) => setApiKeyInput(e.currentTarget.value)}
                    />
                  </div>
                  <div class="sv-field">
                    <label for="v-url">Base URL</label>
                    <input
                      id="v-url"
                      class="sv-input sv-mono"
                      value={baseUrlInput()}
                      onInput={(e) => setBaseUrlInput(e.currentTarget.value)}
                    />
                  </div>
                  <div class="sv-field">
                    <label for="v-model">Default Model</label>
                    <input
                      id="v-model"
                      class="sv-input sv-mono"
                      value={modelInput()}
                      onInput={(e) => setModelInput(e.currentTarget.value)}
                    />
                  </div>
                </div>
                <div class="sv-row">
                  <button
                    type="button"
                    class={`${glassClass("mint", { button: true, ripple: true })} g-btn`}
                    onClick={saveProviderToVault}
                  >
                    Save to DPAPI Vault
                  </button>
                  <button
                    type="button"
                    class={`${glassClass("blue", { button: true, ripple: true })} g-btn`}
                    onClick={() => testProvider(pid())}
                  >
                    Test Live Translation
                  </button>
                </div>
              </div>
            )}
          </Show>

          <div class="sv-field">
            <label for="prov-search">Search providers or modality (text, transcription, speech, vision)</label>
            <input
              id="prov-search"
              type="search"
              class="sv-input"
              placeholder="OpenAI, Anthropic, DeepSeek, Gemini, ElevenLabs, Deepgram, OpenRouter..."
              value={providerQuery()}
              onInput={(e) => setProviderQuery(e.currentTarget.value)}
            />
          </div>

          <div class="sv-grid-3">
            <For each={filteredProviders()}>
              {(p) => {
                const isConn = () => Boolean(connectedProviders()[p.id])
                return (
                  <article class={`${glassClass(isConn() ? "mint-track" : "gray", { still: true })} sv-item-card`}>
                    <div class="sv-row sv-space">
                      <strong>{p.name}</strong>
                      <span class={`${glassClass(isConn() ? "green" : "white", { still: true })} sv-badge`}>
                        {isConn() ? "Vault Connected" : p.authMode}
                      </span>
                    </div>
                    <div class="sv-row">
                      <For each={p.modalities}>
                        {(mod) => <span class={`${glassClass("blue", { still: true })} sv-badge`}>{mod}</span>}
                      </For>
                    </div>
                    <span class="sv-muted sv-mono">{p.env[0]}</span>
                    <div class="sv-row">
                      <button
                        type="button"
                        class={`${glassClass(isConn() ? "white" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => openConnectEditor(p.id)}
                      >
                        {isConn() ? "Configure" : "Connect"}
                      </button>
                      <Show when={isConn()}>
                        <button
                          type="button"
                          class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={async () => {
                            await daemon.vaultRemove(p.id)
                            setConnectedProviders((prev) => ({ ...prev, [p.id]: false }))
                            props.onToast(`Removed ${p.name} from Vault`)
                          }}
                        >
                          Disconnect
                        </button>
                      </Show>
                    </div>
                  </article>
                )
              }}
            </For>
          </div>
        </section>
      </Show>

      {/* TIER 3: ONE-CLICK CLOUD GPU BRIDGE */}
      <Show when={props.activeTier === "cloud-gpu"}>
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <div>
              <h3 class="sv-panel__title">Tier 3 · One-Click Cloud GPU Compute (In-App)</h3>
              <p class="sv-muted">{props.t("hub_gpu_desc")}</p>
            </div>
            <span class={`${glassClass(gpuConnected() ? "green" : "amber", { still: true })} sv-badge`}>
              {gpuConnected() ? "Ready · Cloud GPU Connected" : "Disconnected"}
            </span>
          </div>

          <div class="sv-grid-3">
            {(
              [
                ["colab-bridge", "Google Colab Bridge (Free / Pro)", "Official WebSocket handshake · auto-boots GPU worker · zero copy-paste"],
                ["modal", "Modal Serverless GPU (3s Boot)", "Pay-per-second L4 / L40S / A100 with automatic idle shutdown"],
                ["runpod", "RunPod Serverless / Pod", "High-VRAM 24–80GB pods for LatentSync 1.6 & batch dubbing"],
                ["byo-node", "Your Own GPU Node (LAN / Tailscale)", "Offload heavy jobs to your desktop PC over LAN or cloudflared"],
              ] as const
            ).map(([id, title, desc]) => (
              <button
                type="button"
                class={`${glassClass(gpuBackend() === id ? "magenta" : "gray", { button: true, ripple: true })} sv-item-card`}
                style={{ "text-align": "start", border: "none", cursor: "pointer" }}
                onClick={() => setGpuBackend(id)}
              >
                <strong>{title}</strong>
                <span class="sv-muted">{desc}</span>
              </button>
            ))}
          </div>

          <div class="sv-row">
            <div class="sv-field">
              <label for="gpu-url">Worker Endpoint / Tunnel URL</label>
              <input
                id="gpu-url"
                class="sv-input sv-mono"
                placeholder={
                  gpuBackend() === "colab-bridge"
                    ? "Paste cloudflared https://*.trycloudflare.com URL from Colab..."
                    : "http://127.0.0.1:8890 or https://seavoice-worker.modal.run"
                }
                value={gpuEndpoint()}
                onInput={(e) => setGpuEndpoint(e.currentTarget.value)}
              />
            </div>
            <div class="sv-field">
              <label for="gpu-tok">Worker Bearer Token</label>
              <input
                id="gpu-tok"
                type="password"
                class="sv-input sv-mono"
                placeholder="sv-colab-..."
                value={gpuToken()}
                onInput={(e) => setGpuToken(e.currentTarget.value)}
              />
            </div>
            <div class="sv-field">
              <label for="gpu-cap">Session Budget Cap (${budgetCap().toFixed(2)})</label>
              <input
                id="gpu-cap"
                type="range"
                min={0}
                max={25}
                step={0.5}
                value={budgetCap()}
                onInput={(e) => setBudgetCap(Number(e.currentTarget.value))}
              />
            </div>
            <div class="sv-field">
              <label for="gpu-idle">Auto-Shutdown on Idle ({idleMin()} min)</label>
              <input
                id="gpu-idle"
                type="range"
                min={2}
                max={30}
                step={1}
                value={idleMin()}
                onInput={(e) => setIdleMin(Number(e.currentTarget.value))}
              />
            </div>
          </div>

          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass(gpuConnected() ? "coral" : "mint", { button: true, ripple: true })} g-btn`}
              onClick={async () => {
                if (gpuConnected()) {
                  await daemon.workerStop()
                  setGpuConnected(false)
                  await refreshWorker()
                  props.onToast("Cloud GPU worker cleanly terminated")
                } else {
                  if (gpuBackend() === "colab-bridge" && !gpuEndpoint().trim()) {
                    const bs = await daemon.workerColabBootstrap(idleMin())
                    if (bs) {
                      setColabInfo(bs)
                      setGpuToken(bs.token)
                      props.onToast("Colab 1-Click bootstrap ready! Copy cell or open Colab, then paste tunnel URL.")
                    } else {
                      const url = buildColabOneClickUrl(18790, "session-handshake")
                      props.onToast(`Colab 1-click bridge ready (${url.slice(0, 48)}...)`)
                    }
                    return
                  }
                  const res = await daemon.workerConnect({
                    backend: gpuBackend(),
                    endpoint_url: gpuEndpoint().trim(),
                    auth_token: gpuToken().trim() || undefined,
                    budget_cap_usd: budgetCap(),
                    idle_shutdown_min: idleMin(),
                  })
                  if (res.ok && res.data?.reachable) {
                    setGpuConnected(true)
                    await refreshWorker()
                    props.onToast(
                      `Connected to ${gpuBackend()} · ${res.data.health?.gpu_name ?? "Remote GPU"} (${res.data.health?.vram_total_mb ?? 0} MB)`,
                    )
                  } else if (res.ok) {
                    props.onToast("Endpoint saved, but /health not reachable yet — start remote worker and click Connect again")
                  } else {
                    props.onToast(res.data?.error ?? "Start SeaVoice daemon to connect Tier 3 Cloud GPU")
                  }
                }
              }}
            >
              {gpuConnected()
                ? props.t("disconnect_gpu")
                : gpuBackend() === "colab-bridge" && !gpuEndpoint().trim()
                  ? "Generate 1-Click Colab Bootstrap"
                  : props.t("connect_gpu")}
            </button>
            <Show when={colabInfo()}>
              {(info) => (
                <button
                  type="button"
                  class={`${glassClass("blue", { button: true, ripple: true })} g-btn`}
                  onClick={() => {
                    void navigator.clipboard?.writeText(info().bootstrap_script)
                    props.onToast("Copied Colab zero-touch bootstrap cell to clipboard!")
                  }}
                >
                  Copy Colab Cell
                </button>
              )}
            </Show>
            <Show when={gpuBackend() === "modal" || gpuBackend() === "runpod"}>
              <button
                type="button"
                class={`${glassClass("amber", { button: true, ripple: true })} g-btn`}
                onClick={async () => {
                  const r = await daemon.workerProvision({
                    backend: gpuBackend(),
                    endpoint_url: gpuEndpoint().trim() || undefined,
                  })
                  props.onToast(
                    r.ok && r.data?.ok
                      ? `${gpuBackend()} serverless GPU verified & ready!`
                      : (r.data?.error ?? `Connect ${gpuBackend()} API key in Tier-2 DPAPI Vault first`),
                  )
                }}
              >
                Verify / Provision via API
              </button>
            </Show>
            <span class={`${glassClass("teal", { still: true })} sv-badge`}>
              Colab WS Handshake: ws://127.0.0.1:8787/api/cloud/ws
            </span>
          </div>

          <Show when={colabInfo()}>
            {(info) => (
              <pre
                class={`${glassClass("gray", { still: true })} sv-item-card sv-mono sv-selectable`}
                style={{ "max-height": "160px", overflow: "auto", margin: 0 }}
              >
                {info().bootstrap_script}
              </pre>
            )}
          </Show>
        </section>
      </Show>
    </div>
  )
}
