import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { LOCAL_MODEL_CATALOG } from "@seavoice/catalog"
import type { ComputeTier } from "@seavoice/protocol"
import {
  daemon,
  subscribeDaemonEvent,
  type BudgetStatus,
  type CatalogMeta,
  type CatalogModelItem,
  type CatalogProviderItem,
  type CustomProviderDef,
  type DownloadProgress,
  type PipelineConfig,
  type UsageSummary,
} from "../lib/daemon.js"
import { LocalProvidersPanel } from "../components/LocalProvidersPanel.js"
import { ProviderLogo } from "../components/providers/ProviderLogo.js"
import { ProviderConnectDialog } from "../components/providers/ProviderConnectDialog.js"
import { CustomProviderModal } from "../components/providers/CustomProviderModal.js"
import { CloudModelPickerModal } from "../components/providers/CloudModelPickerModal.js"
import { ManageModelsModal } from "../components/providers/ManageModelsModal.js"
import { formatRelativeAge, formatUsd, modalityLabel } from "../components/providers/format.js"

interface Props {
  t: (k: string) => string
  activeTier: ComputeTier
  setActiveTier: (tier: ComputeTier) => void
  pipeSummary?: PipelineConfig | null
  onPipelineChanged?: (cfg: PipelineConfig) => void
  onLocalStatusChanged?: (info: { online: boolean; starting: boolean }) => void
  onOpenRuntimeSettings?: () => void
  onToast: (msg: string) => void
}

const POPULAR_VOICE_IDS = new Set([
  "openai",
  "anthropic",
  "google",
  "deepseek",
  "groq",
  "openrouter",
  "deepgram",
  "soniox",
  "assemblyai",
  "cartesia",
  "mistral",
  "xai",
  "togetherai",
  "fireworks-ai",
  "amazon-bedrock",
  "azure",
  "google-vertex",
  "cloudflare-workers-ai",
])

export function ComputeHubWorkspace(props: Props) {
  const [providerQuery, setProviderQuery] = createSignal("")
  const [modalityFilter, setModalityFilter] = createSignal<string>("all")
  const [allProviders, setAllProviders] = createSignal<CatalogProviderItem[]>([])
  const [customProviders, setCustomProviders] = createSignal<CustomProviderDef[]>([])
  const [catalogMeta, setCatalogMeta] = createSignal<CatalogMeta | null>(null)
  const [cloudLoading, setCloudLoading] = createSignal(true)
  const [cloudError, setCloudError] = createSignal<string | null>(null)
  const [syncingCatalog, setSyncingCatalog] = createSignal(false)
  const [allLimit, setAllLimit] = createSignal(60)
  const [pipeCfg, setPipeCfg] = createSignal<PipelineConfig | null>(null)
  const [usage, setUsage] = createSignal<UsageSummary | null>(null)
  const [budget, setBudget] = createSignal<BudgetStatus | null>(null)
  const [testingStrip, setTestingStrip] = createSignal(false)

  // Modals
  const [connectProvider, setConnectProvider] = createSignal<CatalogProviderItem | null>(null)
  const [customOpen, setCustomOpen] = createSignal(false)
  const [editingCustom, setEditingCustom] = createSignal<CustomProviderDef | null>(null)
  const [pickerRole, setPickerRole] = createSignal<"translation" | "asr" | "fallback" | null>(null)
  const [manageOpen, setManageOpen] = createSignal(false)

  // Local offline GGUF state
  const [installedMap, setInstalledMap] = createSignal<Record<string, boolean>>({})
  const [dlProgress, setDlProgress] = createSignal<Record<string, DownloadProgress>>({})
  const [llmRunning, setLlmRunning] = createSignal(false)
  const [llmActiveModelId, setLlmActiveModelId] = createSignal<string | null>(null)
  const [showOfflineGguf, setShowOfflineGguf] = createSignal(false)

  let importFileRef: HTMLInputElement | undefined

  const refreshCloudState = async () => {
    setCloudLoading(true)
    setCloudError(null)
    try {
      const [statusRes, provRes, customRes, cfgRes, usageRes] = await Promise.all([
        daemon.catalogStatus(),
        daemon.catalogProviders({ limit: 500, include_subscriptions: true }),
        daemon.customProvidersList(),
        daemon.pipelineGet(),
        daemon.usageSummary({ range: "today" }),
      ])
      if (statusRes?.ok) setCatalogMeta(statusRes.meta)
      // Defense in depth: local providers belong in the two Local sections only.
      if (provRes?.ok) {
        setAllProviders((provRes.providers ?? []).filter((p) => !p.is_local))
      } else {
        setAllProviders([])
        setCloudError("Unable to load cloud providers from the local daemon.")
      }
      if (customRes?.ok) setCustomProviders(customRes.providers ?? [])
      if (cfgRes) setPipeCfg(cfgRes)
      if (usageRes?.ok) {
        setUsage(usageRes.summary)
        setBudget(usageRes.budget)
      } else {
        setUsage(null)
        setBudget(null)
      }
    } catch {
      setAllProviders([])
      setUsage(null)
      setBudget(null)
      setCloudError("Daemon unreachable while loading cloud providers.")
    } finally {
      setCloudLoading(false)
    }
  }

  onMount(() => {
    let disposed = false
    let refreshTimer: number | undefined
    let offProg: (() => void) | null = null
    let offProv: (() => void) | null = null

    onCleanup(() => {
      disposed = true
      if (refreshTimer) window.clearTimeout(refreshTimer)
      refreshTimer = undefined
      offProg?.()
      offProv?.()
      offProg = null
      offProv = null
    })

    void (async () => {
      const [catRes, llm] = await Promise.all([
        daemon.modelsCatalog(),
        daemon.llmStatus(),
        refreshCloudState(),
      ])
      if (disposed) return
      if (llm) {
        setLlmRunning(llm.running)
        setLlmActiveModelId(llm.running ? (llm.model_id ?? null) : null)
      }
      if (catRes?.models) {
        const inst: Record<string, boolean> = {}
        for (const m of catRes.models) inst[m.id] = m.installed
        setInstalledMap(inst)
      }

      const subProg = subscribeDaemonEvent("progress", (raw) => {
        if (disposed) return
        let prog: DownloadProgress
        try {
          prog = JSON.parse(raw) as DownloadProgress
        } catch {
          return
        }
        if (prog.model_id === "vulkan-sdk" || prog.model_id === "silero-vad") return
        setDlProgress((prev) => ({ ...prev, [prog.model_id]: prog }))
        if (prog.stage === "installed") {
          setInstalledMap((prev) => ({ ...prev, [prog.model_id]: true }))
          props.onToast(`${prog.model_id} installed & SHA-256 verified!`)
        }
      })
      const subProv = subscribeDaemonEvent("provider", () => {
        if (disposed) return
        if (refreshTimer) window.clearTimeout(refreshTimer)
        refreshTimer = window.setTimeout(() => {
          refreshTimer = undefined
          if (!disposed) void refreshCloudState()
        }, 250)
      })
      if (disposed) {
        subProg()
        subProv()
        return
      }
      offProg = subProg
      offProv = subProv
    })()
  })

  const connectedIdSet = createMemo(() => {
    const s = new Set<string>()
    for (const p of allProviders()) {
      if (p.connected) s.add(p.id)
    }
    return s
  })

  const filteredProviders = createMemo(() => {
    const q = providerQuery().trim().toLowerCase()
    const mod = modalityFilter()
    return allProviders().filter((p) => {
      if (p.is_local) return false
      if (mod !== "all" && !p.model_types.includes(mod)) return false
      if (!q) return true
      return (
        p.name.toLowerCase().includes(q) ||
        p.id.toLowerCase().includes(q) ||
        p.env.some((e) => e.toLowerCase().includes(q)) ||
        p.model_types.some((m) => m.toLowerCase().includes(q))
      )
    })
  })

  const connectedProviders = createMemo(() => filteredProviders().filter((p) => p.connected))
  const customCatalogProviders = createMemo(() => filteredProviders().filter((p) => p.is_custom && !p.connected))
  const popularProviders = createMemo(() =>
    filteredProviders()
      .filter((p) => !p.connected && !p.is_custom && (p.featured_rank != null || POPULAR_VOICE_IDS.has(p.id)))
      .sort((a, b) => (a.featured_rank ?? 99) - (b.featured_rank ?? 99)),
  )
  const otherProviders = createMemo(() =>
    filteredProviders().filter(
      (p) => !p.connected && !p.is_custom && p.featured_rank == null && !POPULAR_VOICE_IDS.has(p.id),
    ),
  )

  const offlineTranslators = createMemo(() =>
    LOCAL_MODEL_CATALOG.filter((m) => m.category === "translation"),
  )

  const syncModelsDev = async () => {
    setSyncingCatalog(true)
    try {
      const res = await daemon.catalogRefresh(true)
      if (res.ok && res.data?.meta) {
        setCatalogMeta(res.data.meta)
        await refreshCloudState()
        props.onToast(
          res.data.changed
            ? `Synced ${res.data.meta.provider_count} providers · ${res.data.meta.model_count.toLocaleString()} models`
            : `Catalog already up to date (${res.data.meta.model_count.toLocaleString()} models)`,
        )
      } else {
        props.onToast(`Catalog sync failed: ${res.data?.error ?? "offline"}`)
      }
    } finally {
      setSyncingCatalog(false)
    }
  }

  const applyModelSelection = async (
    role: "translation" | "asr" | "fallback",
    model: CatalogModelItem,
    variant?: string,
  ) => {
    const cur = pipeCfg() ?? props.pipeSummary ?? (await daemon.pipelineGet())
    if (!cur) {
      props.onToast("Failed to save model selection: daemon offline.")
      return
    }
    let next: PipelineConfig
    if (role === "translation") {
      next = {
        ...cur,
        translation_tier: "cloud-api",
        translation_provider_id: model.provider_id,
        translation_model: model.id,
        translation_variant: variant ?? null,
      }
    } else if (role === "asr") {
      next = {
        ...cur,
        asr_tier: "cloud-api",
        asr_provider_id: model.provider_id,
        asr_model: model.id,
      }
    } else {
      const chain = [...(cur.fallback_chain ?? [])]
      const normKey = (p: string, m: string, v?: string | null) =>
        `${p.trim().toLowerCase()}|${m.trim()}|${(v ?? "").trim()}`
      const targetKey = normKey(model.provider_id, model.id, variant)
      const exists = chain.some((c) => normKey(c.provider_id, c.model, c.variant) === targetKey)
      if (!exists) chain.push({ provider_id: model.provider_id, model: model.id, variant: variant ?? null })
      next = {
        ...cur,
        fallback_provider_id: chain[0]?.provider_id ?? null,
        fallback_model: chain[0]?.model ?? null,
        fallback_chain: chain,
      }
    }
    const r = await daemon.pipelineSet(next)
    if (r.ok && r.data?.ok !== false) {
      const applied = r.data?.config ?? next
      setPipeCfg(applied)
      props.onPipelineChanged?.(applied)
      props.onToast(`${role.toUpperCase()} → ${model.provider_id}/${model.id}${variant ? `#${variant}` : ""}`)
    } else {
      props.onToast(`Failed to save ${role} model: ${r.data?.error ?? "daemon error"}`)
    }
  }

  const testActiveTranslator = async () => {
    const cfg = pipeCfg() ?? props.pipeSummary
    if (!cfg) {
      props.onToast("Daemon offline: cannot test active translator.")
      return
    }
    setTestingStrip(true)
    try {
      const r = await daemon.providerTest({
        provider_id: cfg.translation_provider_id,
        model_id: cfg.translation_model,
        model_type: "chat",
      })
      if (r.ok && r.data?.ok) {
        props.onToast(`OK (${r.data.latency_ms}ms) → ${r.data.sample_output || cfg.translation_model}`)
      } else {
        const err = r.data?.error
        const msg = typeof err === "string" ? err : err?.message || "check API key / connection"
        props.onToast(`Test failed: ${msg}`)
      }
    } finally {
      setTestingStrip(false)
    }
  }

  const exportSanitized = async () => {
    const cfg = await daemon.providersExport()
    if (!cfg) {
      props.onToast("Daemon offline")
      return
    }
    const blob = new Blob([JSON.stringify(cfg, null, 2)], { type: "application/json" })
    const u = URL.createObjectURL(blob)
    const a = document.createElement("a")
    a.href = u
    a.download = `seavoice-providers-${new Date().toISOString().slice(0, 10)}.json`
    a.click()
    URL.revokeObjectURL(u)
    props.onToast("Exported sanitized provider config (zero secrets)")
  }

  const importSanitized = async (file: File) => {
    try {
      const parsed = JSON.parse(await file.text()) as Record<string, unknown>
      const r = await daemon.providersImport(parsed)
      if (r.ok && r.data?.ok) {
        await refreshCloudState()
        props.onToast(`Imported ${r.data.imported_custom_providers ?? 0} custom providers`)
      } else {
        props.onToast(`Import failed: ${r.data?.error ?? "invalid JSON"}`)
      }
    } catch (e) {
      props.onToast(`Import failed: ${e instanceof Error ? e.message : String(e)}`)
    }
  }

  const renderProviderRow = (p: CatalogProviderItem) => {
    const customDef = () => (p.is_custom ? customProviders().find((c) => c.id === p.id) ?? null : null)
    return (
      <div class="sv-list-row">
        <div class="sv-row" style={{ gap: "11px", flex: "1", "min-width": "0" }}>
          <ProviderLogo id={p.id} name={p.name} size={22} />
          <div class="sv-list-row__main">
            <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
              <strong>{p.name}</strong>
              <Show when={p.connected}>
                <span class="sv-mini-tag is-green">
                  ● {p.account_count > 1 ? `${p.account_count} ${props.t("hub_accounts")}` : props.t("local_connected")}
                </span>
              </Show>
              <Show when={!p.connected && (p.env_detected?.length ?? 0) > 0}>
                <span class="sv-mini-tag is-amber">ENV: {p.env_detected[0]}</span>
              </Show>
              <Show when={p.is_custom}>
                <span class="sv-mini-tag">CUSTOM</span>
              </Show>
              <Show when={p.active_account?.cooldown_until && p.active_account.cooldown_until > Date.now() / 1000}>
                <span class="sv-mini-tag is-coral">COOLDOWN</span>
              </Show>
              <For each={p.model_types.slice(0, 4)}>
                {(mod) => <span class="sv-mini-tag">{modalityLabel(mod)}</span>}
              </For>
            </div>
            <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
              {p.id} · {p.model_count} models
              {p.active_account?.key_hint ? ` · ${p.active_account.key_hint}` : p.env[0] ? ` · ${p.env[0]}` : ""}
              {p.active_account?.last_latency_ms ? ` · ${p.active_account.last_latency_ms}ms` : ""}
            </span>
          </div>
        </div>
        <div class="sv-list-row__action">
          <Show when={p.is_custom && customDef()}>
            {(cd) => (
              <button
                type="button"
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => {
                  setEditingCustom(cd())
                  setCustomOpen(true)
                }}
              >
                {props.t("hub_edit_relay")}
              </button>
            )}
          </Show>
          <button
            type="button"
            class={`${glassClass(p.connected ? "white" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => setConnectProvider(p)}
          >
            {p.connected ? props.t("hub_configure") : props.t("local_connect")}
          </button>
        </div>
      </div>
    )
  }

  const effectiveTier = () => (props.activeTier === "cloud-api" ? "cloud-api" : "local")

  return (
    <div class="sv-main">
      {/* Clean 2-Tier Selector: Local AI vs Cloud APIs */}
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("hub_live_title")}</h2>
            <p class="sv-muted">{props.t("hub_live_desc")}</p>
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

      {/* TIER 1: LOCAL LIVE TRANSLATE STACK */}
      <Show when={effectiveTier() === "local"}>
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-hex-stack">
            <Show when={props.onOpenRuntimeSettings}>
              <div class="sv-row sv-space" style={{ "padding-inline": "2px" }}>
                <span class="sv-muted" style={{ "font-size": "12px" }}>
                  {props.t("rt_llama_bundled_desc")}
                </span>
                <button
                  type="button"
                  class="sv-link-btn"
                  onClick={() => props.onOpenRuntimeSettings?.()}
                >
                  {props.t("rt_manage_in_settings")} ›
                </button>
              </div>
            </Show>

            <LocalProvidersPanel
              t={props.t}
              onToast={props.onToast}
              autoBootstrap={false}
              onStateChange={(st) => {
                props.onLocalStatusChanged?.({ online: st.online, starting: st.starting })
                if (st.config) {
                  setPipeCfg(st.config)
                  props.onPipelineChanged?.(st.config)
                }
              }}
            />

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
                      <div class="sv-row" style={{ gap: "7px" }}>
                        <strong>{props.t("hub_llama_title")}</strong>
                        <span class="sv-mini-tag is-green">✓ {props.t("rt_bundled")}</span>
                      </div>
                      <span class="sv-muted">{props.t("rt_llama_bundled_desc")}</span>
                    </div>
                    <Show when={props.onOpenRuntimeSettings}>
                      <div class="sv-list-row__action">
                        <button
                          type="button"
                          class="sv-link-btn"
                          onClick={() => props.onOpenRuntimeSettings?.()}
                        >
                          {props.t("rt_manage_in_settings")} ›
                        </button>
                      </div>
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
                              {(() => {
                                const isThisRunning = () => llmRunning() && llmActiveModelId() === m.id
                                return (
                                  <button
                                    type="button"
                                    class={`${glassClass(isThisRunning() ? "coral" : "blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                                    onClick={async () => {
                                      if (isThisRunning()) {
                                        const sr = await daemon.llmStop()
                                        if (sr?.ok) {
                                          setLlmRunning(false)
                                          setLlmActiveModelId(null)
                                          props.onToast("llama-server stopped")
                                        } else {
                                          props.onToast("Failed to stop llama-server")
                                        }
                                      } else {
                                        const r = await daemon.llmStart(m.id)
                                        if (r.ok && r.data?.ok) {
                                          setLlmRunning(true)
                                          setLlmActiveModelId(m.id)
                                          props.onToast(`llama-server running ${m.name}`)
                                        } else {
                                          props.onToast(r.data?.error ?? "Install llama-server first")
                                        }
                                      }
                                    }}
                                  >
                                    {isThisRunning() ? props.t("hub_stop") : props.t("hub_launch")}
                                  </button>
                                )
                              })()}
                            </Show>
                            <Show
                              when={downloading()}
                              fallback={
                                <Show
                                  when={!installed()}
                                  fallback={
                                    <span class="sv-mini-tag is-green" title="Model is installed and verified on disk">
                                      {props.t("hub_installed")}
                                    </span>
                                  }
                                >
                                  <button
                                    type="button"
                                    class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                                    onClick={async () => {
                                      const r = await daemon.modelDownload(m.id)
                                      if (r.ok && r.data?.ok !== false) {
                                        props.onToast(`Started SHA-256 download for ${m.name}`)
                                      } else {
                                        props.onToast(r.data?.error ?? "Daemon offline")
                                      }
                                    }}
                                  >
                                    {`${props.t("hub_download")} ${m.sizeGb} GB`}
                                  </button>
                                </Show>
                              }
                            >
                              <button
                                type="button"
                                class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                                onClick={async () => {
                                  const cr = await daemon.modelCancel(m.id)
                                  if (!cr?.ok) props.onToast(`Failed to cancel ${m.name}`)
                                }}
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

      {/* TIER 2: OPENCODE × MODELS.DEV FULL CLOUD PROVIDER HUB */}
      <Show when={effectiveTier() === "cloud-api"}>
        {/* Active Pipeline Strip */}
        <Show when={props.pipeSummary ?? pipeCfg()}>
          {(cfg) => (
            <section class={`${glassClass("white")} sv-panel sv-active-strip`}>
              <div class="sv-active-strip__grid">
                <div class="sv-active-strip__item">
                  <span class="sv-hex-label">ASR</span>
                  <div class="sv-row" style={{ gap: "6px" }}>
                    <ProviderLogo id={cfg().asr_provider_id} size={16} />
                    <strong class="sv-mono" dir="ltr" style={{ "font-size": "12.5px" }}>
                      {cfg().asr_provider_id}/{cfg().asr_model}
                    </strong>
                    <button
                      type="button"
                      class="sv-link-btn"
                      onClick={() => setPickerRole("asr")}
                    >
                      {props.t("hub_change")}
                    </button>
                  </div>
                </div>

                <div class="sv-active-strip__item">
                  <span class="sv-hex-label">{props.t("live_translator")}</span>
                  <div class="sv-row" style={{ gap: "6px" }}>
                    <ProviderLogo id={cfg().translation_provider_id} size={16} />
                    <strong class="sv-mono" dir="ltr" style={{ "font-size": "12.5px" }}>
                      {cfg().translation_provider_id}/{cfg().translation_model}
                    </strong>
                    <button
                      type="button"
                      class="sv-link-btn"
                      onClick={() => setPickerRole("translation")}
                    >
                      {props.t("hub_change")}
                    </button>
                    <button
                      type="button"
                      class="sv-link-btn"
                      disabled={testingStrip()}
                      onClick={() => void testActiveTranslator()}
                    >
                      {testingStrip() ? "..." : props.t("local_test")}
                    </button>
                  </div>
                </div>

                <div class="sv-active-strip__item">
                  <span class="sv-hex-label">{props.t("hub_fallback_label")}</span>
                  <div class="sv-row" style={{ gap: "6px" }}>
                    <span class="sv-mono" dir="ltr" style={{ "font-size": "12px" }}>
                      {(cfg().fallback_chain?.length ?? 0) > 0
                        ? `${cfg().fallback_chain!.length} hops`
                        : cfg().fallback_provider_id
                          ? `${cfg().fallback_provider_id}/${cfg().fallback_model || ""}`
                          : "none"}
                    </span>
                    <button
                      type="button"
                      class="sv-link-btn"
                      onClick={() => setPickerRole("fallback")}
                    >
                      + {props.t("hub_add")}
                    </button>
                  </div>
                </div>

                <div class="sv-active-strip__item">
                  <span class="sv-hex-label">{props.t("hub_today_cost")}</span>
                  <div class="sv-row" style={{ gap: "6px" }}>
                    <Show
                      when={usage()}
                      fallback={<span class="sv-muted sv-mono" style={{ "font-size": "12px" }}>—</span>}
                    >
                      {(u) => (
                        <>
                          <strong class="sv-mono" dir="ltr" style={{ "font-size": "13px" }}>
                            {formatUsd(u().cost_usd)}
                          </strong>
                          <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                            ({u().requests} req)
                          </span>
                        </>
                      )}
                    </Show>
                    <Show when={budget()?.warning}>
                      <span class="sv-mini-tag is-amber">BUDGET</span>
                    </Show>
                    <Show when={budget()?.exceeded}>
                      <span class="sv-mini-tag is-coral">CAPPED</span>
                    </Show>
                  </div>
                </div>
              </div>
            </section>
          )}
        </Show>

        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head" style={{ "flex-wrap": "wrap", gap: "10px" }}>
            <div>
              <h3 class="sv-panel__title">
                {props.t("hub_vault_title")}
                {!cloudLoading() && !cloudError() ? ` (${allProviders().length})` : ""}
              </h3>
              <p class="sv-muted">
                <Show when={catalogMeta()} fallback={props.t("hub_vault_desc")}>
                  {(m) => (
                    <>
                      {m().provider_count} providers · {m().model_count.toLocaleString()} models
                      {m().updated_at_epoch ? ` · updated ${formatRelativeAge(m().updated_at_epoch)}` : ""}
                      {m().from_cache ? " (cache)" : " (snapshot)"}
                    </>
                  )}
                </Show>
              </p>
            </div>
            <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
              <input
                type="search"
                class="sv-input sv-input--compact"
                placeholder={props.t("hub_search_prov_ph")}
                aria-label={props.t("hub_search_prov_ph")}
                value={providerQuery()}
                onInput={(e) => setProviderQuery(e.currentTarget.value)}
              />
              <button
                type="button"
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => setPickerRole("translation")}
              >
                {props.t("hub_browse_models")}
              </button>
              <button
                type="button"
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => setManageOpen(true)}
              >
                {props.t("hub_manage_models")}
              </button>
              <button
                type="button"
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void exportSanitized()}
              >
                {props.t("hub_export_cfg")}
              </button>
              <button
                type="button"
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => importFileRef?.click()}
              >
                {props.t("hub_import_cfg")}
              </button>
              <input
                ref={importFileRef}
                type="file"
                accept="application/json"
                style={{ display: "none" }}
                onChange={(e) => {
                  const f = e.currentTarget.files?.[0]
                  if (f) void importSanitized(f)
                  e.currentTarget.value = ""
                }}
              />
              <button
                type="button"
                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => {
                  setEditingCustom(null)
                  setCustomOpen(true)
                }}
              >
                + {props.t("hub_custom_provider")}
              </button>
              <button
                type="button"
                disabled={syncingCatalog()}
                class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void syncModelsDev()}
              >
                {syncingCatalog() ? props.t("hub_syncing") : props.t("hub_sync_models")}
              </button>
            </div>
          </div>

          <div class="sv-cpick__pills" style={{ "margin-bottom": "6px" }}>
            {(
              [
                ["all", "All"],
                ["chat", "MT / Chat"],
                ["transcription", "ASR"],
                ["realtime", "Realtime"],
                ["speech", "TTS"],
                ["embedding", "Embed"],
                ["image", "Image"],
              ] as const
            ).map(([id, label]) => (
              <button
                type="button"
                class={`sv-pill-btn ${modalityFilter() === id ? "is-active" : ""}`}
                onClick={() => setModalityFilter(id)}
              >
                {label}
              </button>
            ))}
          </div>

          <Show when={cloudError()}>
            <div class="sv-alert-inline" role="alert" style={{ "margin-bottom": "10px" }}>
              {cloudError()}
              <button
                type="button"
                class="sv-link-btn"
                style={{ "margin-inline-start": "8px" }}
                onClick={() => void refreshCloudState()}
              >
                Retry
              </button>
            </div>
          </Show>
          <Show when={cloudLoading() && allProviders().length === 0 && !cloudError()}>
            <p class="sv-muted" style={{ padding: "12px 2px" }}>{props.t("cpick_loading")}</p>
          </Show>
          <Show
            when={
              !cloudLoading() &&
              !cloudError() &&
              connectedProviders().length === 0 &&
              customCatalogProviders().length === 0 &&
              popularProviders().length === 0 &&
              otherProviders().length === 0
            }
          >
            <p class="sv-muted" style={{ padding: "12px 2px" }}>{props.t("cpick_empty")}</p>
          </Show>

          {/* 1. Connected Providers */}
          <Show when={connectedProviders().length > 0}>
            <div class="sv-hex-section">
              <span class="sv-hex-label">
                {props.t("hub_sec_connected")} ({connectedProviders().length})
              </span>
              <div class="sv-group-card">
                <For each={connectedProviders()}>{renderProviderRow}</For>
              </div>
            </div>
          </Show>

          {/* 2. Custom Relays (unconnected) */}
          <Show when={customCatalogProviders().length > 0}>
            <div class="sv-hex-section">
              <span class="sv-hex-label">
                {props.t("hub_sec_custom")} ({customCatalogProviders().length})
              </span>
              <div class="sv-group-card">
                <For each={customCatalogProviders()}>{renderProviderRow}</For>
              </div>
            </div>
          </Show>

          {/* 3. Popular for Live Translate */}
          <Show when={popularProviders().length > 0}>
            <div class="sv-hex-section">
              <span class="sv-hex-label">
                {props.t("hub_sec_popular")} ({popularProviders().length})
              </span>
              <div class="sv-group-card">
                <For each={popularProviders()}>{renderProviderRow}</For>
              </div>
            </div>
          </Show>

          {/* 4. All Remaining Providers (paginated for 60fps) */}
          <Show when={otherProviders().length > 0}>
            <div class="sv-hex-section">
              <span class="sv-hex-label">
                {props.t("hub_sec_all")} ({otherProviders().length})
              </span>
              <div class="sv-group-card">
                <For each={otherProviders().slice(0, allLimit())}>{renderProviderRow}</For>
              </div>
              <Show when={otherProviders().length > allLimit()}>
                <div style={{ display: "flex", "justify-content": "center", "margin-top": "10px" }}>
                  <button
                    type="button"
                    class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => setAllLimit((l) => l + 80)}
                  >
                    {props.t("hub_load_more")} ({otherProviders().length - allLimit()})
                  </button>
                </div>
              </Show>
            </div>
          </Show>
        </section>

        <ProviderConnectDialog
          open={connectProvider() !== null}
          provider={connectProvider()}
          t={props.t}
          onClose={() => setConnectProvider(null)}
          onChanged={() => void refreshCloudState()}
          onUseModel={(role, model, variant) => void applyModelSelection(role, model, variant)}
          onToast={props.onToast}
        />

        <CustomProviderModal
          open={customOpen()}
          editing={editingCustom()}
          onClose={() => setCustomOpen(false)}
          onSaved={() => void refreshCloudState()}
          onToast={props.onToast}
        />

        <CloudModelPickerModal
          open={pickerRole() !== null}
          initialType={pickerRole() === "asr" ? "transcription" : "chat"}
          connectedProviderIds={connectedIdSet()}
          forceConnectedOnly={pickerRole() === "fallback"}
          selectedKey={
            pickerRole() === "asr" && pipeCfg()
              ? `${pipeCfg()!.asr_provider_id}/${pipeCfg()!.asr_model}`
              : pickerRole() === "translation" && pipeCfg()
                ? `${pipeCfg()!.translation_provider_id}/${pipeCfg()!.translation_model}`
                : undefined
          }
          t={props.t}
          onClose={() => setPickerRole(null)}
          onSelect={(model, variant) => {
            const role = pickerRole() ?? "translation"
            void applyModelSelection(role, model, variant)
          }}
          onConnectProvider={(pid) => {
            const p = allProviders().find((x) => x.id === pid)
            if (p) setConnectProvider(p)
          }}
          onOpenManage={() => setManageOpen(true)}
        />

        <ManageModelsModal
          open={manageOpen()}
          providers={allProviders()}
          t={props.t}
          onClose={() => setManageOpen(false)}
          onToast={props.onToast}
        />
      </Show>
    </div>
  )
}
