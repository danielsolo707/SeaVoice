import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { PROVIDER_REGISTRY } from "@seavoice/ai"
import { fetchModelsDevCatalog, LOCAL_MODEL_CATALOG } from "@seavoice/catalog"
import type { ComputeTier } from "@seavoice/protocol"
import { DAEMON_BASE, daemon, type DownloadProgress, type PipelineConfig } from "../lib/daemon.js"
import { LocalProvidersPanel } from "../components/LocalProvidersPanel.js"

interface Props {
  t: (k: string) => string
  activeTier: ComputeTier
  setActiveTier: (tier: ComputeTier) => void
  onPipelineChanged?: (cfg: PipelineConfig) => void
  onLocalStatusChanged?: (info: { online: boolean; starting: boolean }) => void
  onToast: (msg: string) => void
}

export function ComputeHubWorkspace(props: Props) {
  const [providerQuery, setProviderQuery] = createSignal("")
  const [connectedProviders, setConnectedProviders] = createSignal<Record<string, boolean>>({})
  const [editingProvider, setEditingProvider] = createSignal<string | null>(null)
  const [apiKeyInput, setApiKeyInput] = createSignal("")
  const [baseUrlInput, setBaseUrlInput] = createSignal("")
  const [modelInput, setModelInput] = createSignal("")
  const [modelsDevCount, setModelsDevCount] = createSignal<number | null>(null)
  const [installedMap, setInstalledMap] = createSignal<Record<string, boolean>>({})
  const [dlProgress, setDlProgress] = createSignal<Record<string, DownloadProgress>>({})
  const [llmRunning, setLlmRunning] = createSignal(false)
  const [showOfflineGguf, setShowOfflineGguf] = createSignal(false)

  onMount(async () => {
    const [vaultRes, catRes, llm] = await Promise.all([
      daemon.vaultList(),
      daemon.modelsCatalog(),
      daemon.llmStatus(),
    ])
    if (llm) setLlmRunning(llm.running)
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
        let prog: DownloadProgress
        try {
          prog = JSON.parse(ev.data) as DownloadProgress
        } catch {
          return
        }
        // Vulkan SDK & Silero VAD are handled by LocalProvidersPanel's Prerequisites section.
        if (prog.model_id === "vulkan-sdk" || prog.model_id === "silero-vad") return
        setDlProgress((prev) => ({ ...prev, [prog.model_id]: prog }))
        if (prog.stage === "installed") {
          setInstalledMap((prev) => ({ ...prev, [prog.model_id]: true }))
          props.onToast(
            prog.model_id === "llama-server"
              ? (prog.message || "llama-server installed!")
              : `${prog.model_id} installed & SHA-256 verified!`,
          )
        }
      }
      onCleanup(() => es.close())
    } catch {
      /* daemon optional */
    }
  })

  // Strictly Live Translate offline GGUF translators (no TTS, Lip-Sync, OCR, or Separation bloat!)
  const offlineTranslators = createMemo(() =>
    LOCAL_MODEL_CATALOG.filter((m) => m.category === "translation"),
  )

  // Strictly Live Translate cloud providers (speech-to-text & translation only)
  const liveCloudProviders = createMemo(() => {
    const q = providerQuery().trim().toLowerCase()
    return PROVIDER_REGISTRY.filter((p) => {
      const supportsLive = p.modalities.includes("text") || p.modalities.includes("transcription")
      if (!supportsLive) return false
      if (!q) return true
      return (
        p.name.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        p.modalities.some((m) => m.includes(q))
      )
    })
  })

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
      text: "The movie is about to begin, enjoy!",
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

  const effectiveTier = () => (props.activeTier === "cloud-api" ? "cloud-api" : "local")

  return (
    <div class="sv-main">
      {/* Clean 2-Tier Selector: Local AI vs Cloud APIs (strictly Live Translate) */}
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("hub_live_title")}</h2>
            <p class="sv-muted">
              {props.t("hub_live_desc")}
            </p>
          </div>
          <div class="sv-row" role="radiogroup" aria-label={props.t("hub_mode_aria")}>
            {(
              [
                ["local", props.t("tier_local"), "mint"],
                ["cloud-api", props.t("tier_cloud_api"), "blue"],
              ] as const
            ).map(([id, label, slot]) => (
              <button
                type="button"
                role="radio"
                aria-checked={effectiveTier() === id}
                class={`${glassClass(effectiveTier() === id ? slot : "white", { button: true, ripple: true })} g-btn`}
                onClick={() => props.setActiveTier(id)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>
      </section>

      {/* TIER 1: LOCAL LIVE TRANSLATE STACK (HEX-STYLE GROUPED ROWS) */}
      <Show when={effectiveTier() === "local"}>
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-hex-stack">
            <LocalProvidersPanel
              t={props.t}
              onToast={props.onToast}
              autoBootstrap={false}
              onStateChange={(st) => {
                props.onLocalStatusChanged?.({ online: st.online, starting: st.starting })
                if (st.config) props.onPipelineChanged?.(st.config)
              }}
            />

            {/* Optional Standalone Offline GGUF Translators (collapsed cleanly unless opened) */}
            <div class="sv-hex-section">
              <div class="sv-hex-section__head">
                <span class="sv-hex-label">{props.t("hub_offline_sec")}</span>
                <button
                  type="button"
                  class="sv-link-btn"
                  onClick={() => setShowOfflineGguf((v) => !v)}
                >
                  {showOfflineGguf() ? props.t("hub_hide") : `${offlineTranslators().length} ${props.t("hub_models_count")}`}
                </button>
              </div>

              <Show when={showOfflineGguf()}>
                <div class="sv-group-card">
                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("hub_llama_title")}</strong>
                      <span class="sv-muted">{props.t("hub_llama_desc")}</span>
                      <Show
                        when={
                          dlProgress()["llama-server"]?.stage === "downloading" ||
                          dlProgress()["llama-server"]?.stage === "verifying"
                        }
                      >
                        <div class="sv-meter sv-meter--slim" style={{ "margin-top": "4px" }}>
                          <div
                            class="sv-meter__fill"
                            style={{ width: `${Math.max(4, dlProgress()["llama-server"]!.percent)}%` }}
                          />
                        </div>
                      </Show>
                    </div>
                    <Show
                      when={
                        dlProgress()["llama-server"]?.stage === "downloading" ||
                        dlProgress()["llama-server"]?.stage === "verifying"
                      }
                      fallback={
                        <button
                          type="button"
                          class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={async () => {
                            const r = await daemon.installRuntime("llama-server")
                            props.onToast(
                              r.ok
                                ? "Downloading official llama-server Vulkan binary..."
                                : (r.data?.error ?? "Daemon offline"),
                            )
                          }}
                        >
                          {props.t("hub_llama_install")}
                        </button>
                      }
                    >
                      <button
                        type="button"
                        class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => void daemon.modelCancel("llama-server")}
                      >
                        {props.t("hub_cancel")}
                      </button>
                    </Show>
                  </div>

                  <For each={offlineTranslators()}>
                    {(m) => {
                      const prog = () => dlProgress()[m.id]
                      const downloading = () => prog()?.stage === "downloading"
                      const installed = () => Boolean(installedMap()[m.id])
                      return (
                        <div class="sv-list-row">
                          <div class="sv-list-row__main">
                            <div class="sv-row" style={{ gap: "7px" }}>
                              <strong>{m.name}</strong>
                              <span class="sv-mini-tag">{m.sizeGb} GB</span>
                              <span class="sv-mini-tag is-green">{m.license}</span>
                            </div>
                            <span class="sv-muted">{m.summary}</span>
                            <Show when={downloading()}>
                              <div class="sv-meter sv-meter--slim" style={{ "margin-top": "4px" }}>
                                <div class="sv-meter__fill" style={{ width: `${prog()!.percent}%` }} />
                              </div>
                            </Show>
                          </div>
                          <div class="sv-list-row__action">
                            <Show when={installed()}>
                              <button
                                type="button"
                                class={`${glassClass(llmRunning() ? "coral" : "blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                                onClick={async () => {
                                  if (llmRunning()) {
                                    await daemon.llmStop()
                                    setLlmRunning(false)
                                    props.onToast("llama-server stopped")
                                  } else {
                                    const r = await daemon.llmStart(m.id)
                                    if (r.ok && r.data?.ok) {
                                      setLlmRunning(true)
                                      props.onToast(`llama-server running ${m.name}`)
                                    } else {
                                      props.onToast(r.data?.error ?? "Install llama-server first")
                                    }
                                  }
                                }}
                              >
                                {llmRunning() ? props.t("hub_stop") : props.t("hub_launch")}
                              </button>
                            </Show>
                            <Show
                              when={downloading()}
                              fallback={
                                <button
                                  type="button"
                                  class={`${glassClass(installed() ? "green" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                                  onClick={async () => {
                                    const r = await daemon.modelDownload(m.id)
                                    props.onToast(
                                      r.ok
                                        ? `Started SHA-256 download for ${m.name}`
                                        : (r.data?.error ?? "Daemon offline"),
                                    )
                                  }}
                                >
                                  {installed() ? props.t("hub_installed") : `${props.t("hub_download")} ${m.sizeGb} GB`}
                                </button>
                              }
                            >
                              <button
                                type="button"
                                class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                                onClick={() => void daemon.modelCancel(m.id)}
                              >
                                {props.t("hub_cancel")}
                              </button>
                            </Show>
                          </div>
                        </div>
                      )
                    }}
                  </For>
                </div>
              </Show>
            </div>
          </div>
        </section>
      </Show>

      {/* TIER 2: CLOUD APIS VAULT (HEX-STYLE GROUPED ROWS · ASR & TRANSLATION ONLY) */}
      <Show when={effectiveTier() === "cloud-api"}>
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <div>
              <h3 class="sv-panel__title">{props.t("hub_vault_title")} ({liveCloudProviders().length})</h3>
              <p class="sv-muted">{props.t("hub_vault_desc")}</p>
            </div>
            <div class="sv-row" style={{ gap: "8px" }}>
              <input
                type="search"
                class="sv-input sv-input--compact"
                placeholder={props.t("hub_search_prov_ph")}
                aria-label={props.t("hub_search_prov_ph")}
                value={providerQuery()}
                onInput={(e) => setProviderQuery(e.currentTarget.value)}
              />
              <Show when={modelsDevCount() !== null}>
                <span class="sv-mini-tag is-green">{modelsDevCount()} {props.t("hub_models_synced")}</span>
              </Show>
              <button
                type="button"
                class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={syncModelsDev}
              >
                {props.t("hub_sync_models")}
              </button>
            </div>
          </div>

          <Show when={editingProvider()}>
            {(pid) => (
              <div class={`${glassClass("mint-track")} sv-panel`}>
                <div class="sv-panel__head">
                  <strong>{props.t("local_connect")} {pid()} ({props.t("hub_connect_vault")})</strong>
                  <button
                    type="button"
                    class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => setEditingProvider(null)}
                  >
                    {props.t("hub_cancel")}
                  </button>
                </div>
                <div class="sv-row">
                  <div class="sv-field">
                    <label for="v-key">{props.t("hub_api_key")}</label>
                    <input
                      id="v-key"
                      dir="ltr"
                      type="password"
                      class="sv-input sv-mono"
                      placeholder="sk-..."
                      value={apiKeyInput()}
                      onInput={(e) => setApiKeyInput(e.currentTarget.value)}
                    />
                  </div>
                  <div class="sv-field">
                    <label for="v-url">{props.t("hub_base_url")}</label>
                    <input
                      id="v-url"
                      dir="ltr"
                      class="sv-input sv-mono"
                      style={{ "text-align": "left" }}
                      value={baseUrlInput()}
                      onInput={(e) => setBaseUrlInput(e.currentTarget.value)}
                    />
                  </div>
                  <div class="sv-field">
                    <label for="v-model">{props.t("hub_default_model")}</label>
                    <input
                      id="v-model"
                      dir="ltr"
                      class="sv-input sv-mono"
                      value={modelInput()}
                      onInput={(e) => setModelInput(e.currentTarget.value)}
                    />
                  </div>
                </div>
                <div class="sv-row">
                  <button
                    type="button"
                    class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={saveProviderToVault}
                  >
                    {props.t("hub_save_vault")}
                  </button>
                  <button
                    type="button"
                    class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => testProvider(pid())}
                  >
                    {props.t("local_test")}
                  </button>
                </div>
              </div>
            )}
          </Show>

          <div class="sv-group-card">
            <For each={liveCloudProviders()}>
              {(p) => {
                const isConn = () => Boolean(connectedProviders()[p.id])
                return (
                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <div class="sv-row" style={{ gap: "7px" }}>
                        <strong>{p.name}</strong>
                        <Show when={isConn()}>
                          <span class="sv-mini-tag is-green">● {props.t("local_connected")}</span>
                        </Show>
                        <For each={p.modalities.filter((m) => m === "text" || m === "transcription")}>
                          {(mod) => <span class="sv-mini-tag">{mod === "transcription" ? props.t("hub_mod_asr") : props.t("hub_mod_mt")}</span>}
                        </For>
                      </div>
                      <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                        {p.defaultModels.text || p.defaultModels.transcription || p.id} · {p.env[0]}
                      </span>
                    </div>
                    <div class="sv-list-row__action">
                      <button
                        type="button"
                        class={`${glassClass(isConn() ? "white" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => openConnectEditor(p.id)}
                      >
                        {isConn() ? props.t("hub_configure") : props.t("local_connect")}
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
                          {props.t("hub_disconnect")}
                        </button>
                      </Show>
                    </div>
                  </div>
                )
              }}
            </For>
          </div>
        </section>
      </Show>
    </div>
  )
}
