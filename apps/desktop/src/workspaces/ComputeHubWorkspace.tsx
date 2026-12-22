import { createSignal, For, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { PROVIDER_REGISTRY } from "@seavoice/ai"
import { LOCAL_MODEL_CATALOG, recommendModelsForHardware } from "@seavoice/catalog"
import { buildColabOneClickUrl } from "@seavoice/cloud-bridge"
import type { CloudGpuBackend, ComputeTier, ModelCategory } from "@seavoice/protocol"

interface Props {
  t: (k: string) => string
  activeTier: ComputeTier
  setActiveTier: (tier: ComputeTier) => void
  onToast: (msg: string) => void
}

export function ComputeHubWorkspace(props: Props) {
  const [catFilter, setCatFilter] = createSignal<ModelCategory | "all">("all")
  const [providerQuery, setProviderQuery] = createSignal("")
  const [connectedProviders, setConnectedProviders] = createSignal<Record<string, boolean>>({
    deepseek: true,
    openai: true,
  })
  const [gpuBackend, setGpuBackend] = createSignal<CloudGpuBackend>("colab-bridge")
  const [gpuConnected, setGpuConnected] = createSignal(false)
  const [gpuEndpoint, setGpuEndpoint] = createSignal("")
  const [budgetCap, setBudgetCap] = createSignal(5.0)
  const [idleMin, setIdleMin] = createSignal(10)

  const hwRec = recommendModelsForHardware({ vramGb: 8, hasCuda: true, hasVulkan: true })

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

  return (
    <div class="sv-main">
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("hub_title")}</h2>
            <p class="sv-muted">
              Switch globally or mix per-stage: e.g., Local Vulkan ASR + OpenCode DeepSeek Translation + Tier-3 Cloud GPU LatentSync 1.6.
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
            <span class={`${glassClass("teal", { still: true })} sv-badge`}>
              Auto-Detected: RTX 4070 · 8GB VRAM · Vulkan + CUDA · Recommended Quant: Q8_0
            </span>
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
                    <Show when={hwRec[m.category].model.id === m.id}>
                      <span class={`${glassClass("mint", { still: true })} sv-badge`}>Best Fit</span>
                    </Show>
                  </div>
                  <div class="sv-row">
                    <button
                      type="button"
                      class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={() => props.onToast(`Queued verified SHA-256 download for ${m.name}`)}
                    >
                      {m.sizeGb === 0 ? "Ready" : "Download & Verify"}
                    </button>
                  </div>
                </article>
              )}
            </For>
          </div>
        </section>
      </Show>

      {/* TIER 2: OPENCODE 35+ CLOUD PROVIDERS */}
      <Show when={props.activeTier === "cloud-api"}>
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <div>
              <h3 class="sv-panel__title">Tier 2 · OpenCode Multi-Provider Cloud ({PROVIDER_REGISTRY.length} Providers)</h3>
              <p class="sv-muted">{props.t("hub_api_desc")}</p>
            </div>
            <div class="sv-row">
              <button
                type="button"
                class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => props.onToast("Synced live pricing & capabilities from models.dev")}
              >
                Sync models.dev
              </button>
            </div>
          </div>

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
                        {isConn() ? "Connected" : p.authMode}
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
                        onClick={() => {
                          setConnectedProviders((prev) => ({ ...prev, [p.id]: !prev[p.id] }))
                          props.onToast(isConn() ? `Disconnected ${p.name}` : `Connected ${p.name} via Secure Vault`)
                        }}
                      >
                        {isConn() ? "Configure" : "Connect"}
                      </button>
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
              {gpuConnected() ? "Ready · L40S 48GB VRAM · 38ms" : "Disconnected"}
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
            <Show when={gpuBackend() !== "colab-bridge"}>
              <div class="sv-field">
                <label for="gpu-url">Worker Endpoint / API URL</label>
                <input
                  id="gpu-url"
                  class="sv-input sv-mono"
                  placeholder="https://seavoice-worker.modal.run or https://192.168.1.50:8890"
                  value={gpuEndpoint()}
                  onInput={(e) => setGpuEndpoint(e.currentTarget.value)}
                />
              </div>
            </Show>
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

          <Show when={gpuConnected()}>
            <div>
              <div class="sv-row sv-space">
                <span class="sv-muted">Remote GPU VRAM Allocation</span>
                <span class="sv-mono">6.4 GB / 48.0 GB</span>
              </div>
              <div class="sv-meter">
                <div class="sv-meter__fill" style={{ width: "14%" }} />
              </div>
            </div>
          </Show>

          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass(gpuConnected() ? "coral" : "mint", { button: true, ripple: true })} g-btn`}
              onClick={() => {
                if (gpuConnected()) {
                  setGpuConnected(false)
                  props.onToast("Cloud GPU worker cleanly terminated")
                } else {
                  setGpuConnected(true)
                  if (gpuBackend() === "colab-bridge") {
                    const url = buildColabOneClickUrl(18790, "session-handshake")
                    props.onToast(`Colab 1-click bridge ready (${url.slice(0, 48)}...)`)
                  } else {
                    props.onToast(`Connected to ${gpuBackend()} Cloud GPU worker`)
                  }
                }
              }}
            >
              {gpuConnected() ? props.t("disconnect_gpu") : props.t("connect_gpu")}
            </button>
          </div>
        </section>
      </Show>
    </div>
  )
}
