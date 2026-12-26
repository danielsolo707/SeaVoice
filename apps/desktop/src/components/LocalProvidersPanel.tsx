import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import {
  daemon,
  type DiscoveredLocalModel,
  type DiscoveredLocalProvider,
  type HardwareInfo,
  type PipelineConfig,
  type VerifiedAsrModel,
  type WorkerStatus,
} from "../lib/daemon.js"
import { SpeechModelPickerModal } from "./SpeechModelPickerModal.js"

// Module-level snapshot so switching tabs never flashes "0 verified on disk" / "No LM Studio models found".
let cachedProviders: DiscoveredLocalProvider[] = []
let cachedPipeCfg: PipelineConfig | null = null
let cachedWorkerStat: WorkerStatus | null = null
let cachedHw: HardwareInfo | null = null
let cachedVerifiedAsr: VerifiedAsrModel[] = []

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
  onStateChange?: (state: {
    online: boolean
    starting: boolean
    providerId: string
    model: string
    gpuReady: boolean
    config?: PipelineConfig
  }) => void
  autoBootstrap?: boolean
}

function formatBytes(bytes?: number | null): string {
  if (!bytes || bytes <= 0) return ""
  const gb = bytes / (1024 * 1024 * 1024)
  if (gb >= 1) return `${gb.toFixed(1)} GB`
  return `${Math.round(bytes / (1024 * 1024))} MB`
}

export function LocalProvidersPanel(props: Props) {
  const [providers, setProviders] = createSignal<DiscoveredLocalProvider[]>(cachedProviders)
  const [pipeCfg, setPipeCfg] = createSignal<PipelineConfig | null>(cachedPipeCfg)
  const [workerStat, setWorkerStat] = createSignal<WorkerStatus | null>(cachedWorkerStat)
  const [hw, setHw] = createSignal<HardwareInfo | null>(cachedHw)
  const [verifiedAsr, setVerifiedAsr] = createSignal<VerifiedAsrModel[]>(cachedVerifiedAsr)
  const [pickerOpen, setPickerOpen] = createSignal(false)
  const [pickerView, setPickerView] = createSignal<"compare" | "all">("compare")
  const [scanning, setScanning] = createSignal(false)
  const [bootstrapping, setBootstrapping] = createSignal(false)
  const [busyKey, setBusyKey] = createSignal<string | null>(null)
  const [testingId, setTestingId] = createSignal<string | null>(null)
  const [testResult, setTestResult] = createSignal<string>("")
  const [inlineError, setInlineError] = createSignal<{ title: string; detail: string } | null>(null)
  const [showOtherServers, setShowOtherServers] = createSignal(false)
  const [customUrl, setCustomUrl] = createSignal("")

  const emitStatus = (
    provs: DiscoveredLocalProvider[],
    cfg: PipelineConfig | null,
    wStat: WorkerStatus | null,
    isBooting: boolean,
  ) => {
    const pid = cfg?.translation_provider_id ?? "lmstudio"
    const activeProv = provs.find((p) => p.id === pid)
    props.onStateChange?.({
      online: Boolean(activeProv?.online),
      starting: isBooting,
      providerId: pid,
      model: cfg?.translation_model ?? "",
      gpuReady: Boolean(wStat?.reachable),
      config: cfg ?? undefined,
    })
  }

  const invalidateLocalCaches = () => {
    cachedProviders = []
    cachedPipeCfg = null
    cachedWorkerStat = null
    cachedHw = null
    cachedVerifiedAsr = []
    setProviders([])
    setPipeCfg(null)
    setWorkerStat(null)
    setHw(null)
    setVerifiedAsr([])
    setBootstrapping(false)
  }

  const refresh = async (forceDiskScan = false) => {
    setScanning(true)
    try {
      const custom = customUrl().trim()
      // Fire each query independently so fast results (models/verify 6ms, prereqs 160ms) render immediately
      // instead of blocking the entire panel behind LM Studio / Ollama HTTP probing!
      const pProv = daemon.localProviders({
        ...(custom
          ? custom.includes(":1234")
            ? { lmstudio_url: custom }
            : { custom_url: custom }
          : {}),
        force: forceDiskScan,
      }).then((provRes) => {
        if (provRes?.ok) {
          cachedProviders = provRes.providers ?? []
          setProviders(cachedProviders)
          setBootstrapping(Boolean(provRes.bootstrap_in_progress))
          emitStatus(cachedProviders, pipeCfg(), workerStat(), Boolean(provRes.bootstrap_in_progress))
        } else {
          // Daemon unreachable or returned an error: never report stale cached providers as online.
          cachedProviders = []
          setProviders([])
          setBootstrapping(false)
          emitStatus([], pipeCfg(), null, false)
        }
        return provRes
      })
      const pCfg = daemon.pipelineGet().then((cfgRes) => {
        if (cfgRes) {
          cachedPipeCfg = cfgRes
          setPipeCfg(cfgRes)
        } else {
          cachedPipeCfg = null
          setPipeCfg(null)
        }
        return cfgRes
      })
      const pWorker = daemon.workerStatus().then((wRes) => {
        if (wRes) {
          cachedWorkerStat = wRes
          setWorkerStat(wRes)
        } else {
          cachedWorkerStat = null
          setWorkerStat(null)
        }
        return wRes
      })
      const pHw = daemon.hardware().then((hwRes) => {
        if (hwRes) {
          cachedHw = hwRes
          setHw(hwRes)
        } else {
          cachedHw = null
          setHw(null)
        }
        return hwRes
      })
      const pVer = daemon.modelsVerify().then((verRes) => {
        if (verRes?.ok) {
          cachedVerifiedAsr = verRes.models
          setVerifiedAsr(verRes.models)
        } else {
          cachedVerifiedAsr = []
          setVerifiedAsr([])
        }
        return verRes
      })
      const [provRes, cfgRes, wRes] = await Promise.all([pProv, pCfg, pWorker, pHw, pVer])
      const provOk = Boolean(provRes?.ok)
      const provs = provOk ? (provRes?.providers ?? []) : []
      if (!provOk) {
        cachedProviders = []
        setProviders([])
        setBootstrapping(false)
      }
      const cfg = cfgRes ?? cachedPipeCfg
      const wStat = wRes ?? cachedWorkerStat
      const inProgress = provOk && Boolean(provRes?.bootstrap_in_progress)
      emitStatus(provs, cfg, wStat, inProgress)
      return { provs, cfg, wStat, inProgress }
    } catch (e) {
      invalidateLocalCaches()
      emitStatus([], null, null, false)
      setInlineError({
        title: "Failed to query SeaVoice daemon",
        detail: e instanceof Error ? e.message : String(e),
      })
      return null
    } finally {
      setScanning(false)
    }
  }

  const runSmartBootstrap = async (silent = false) => {
    if (bootstrapping()) return
    setInlineError(null)
    setBootstrapping(true)
    emitStatus(providers(), pipeCfg(), workerStat(), true)
    try {
      const r = await daemon.localBootstrap({
        start_gpu_worker: true,
        start_lmstudio: true,
      })
      const refreshed = await refresh(false)
      if (r.ok && r.data) {
        if (r.data.warnings && r.data.warnings.length > 0) {
          setInlineError({
            title: "Local AI started with warnings",
            detail: r.data.warnings.join(" | "),
          })
        }
        if (!silent && !r.data.in_progress) {
          const parts: string[] = []
          if (r.data.gpu_worker_ready) parts.push("Native Rust Engine Ready")
          if (r.data.lmstudio_ready) parts.push(`LM Studio (${r.data.lmstudio_model || "ready"})`)
          props.onToast(parts.length ? `Connected: ${parts.join(" + ")}` : (r.data.warnings?.[0] ?? "Local check complete"))
        }
      } else {
        setInlineError({
          title: "Local AI bootstrap failed",
          detail: "SeaVoice daemon on 127.0.0.1:8787 did not respond.",
        })
      }
      if (refreshed) {
        emitStatus(refreshed.provs, refreshed.cfg, refreshed.wStat, refreshed.inProgress)
      } else {
        emitStatus([], null, null, false)
      }
    } finally {
      setBootstrapping(false)
      emitStatus(providers(), pipeCfg(), workerStat(), false)
    }
  }

  onMount(() => {
    let disposed = false
    let waitTimer: ReturnType<typeof setInterval> | undefined

    onCleanup(() => {
      disposed = true
      if (waitTimer) clearInterval(waitTimer)
      waitTimer = undefined
    })

    void (async () => {
      const init = await refresh(false)
      if (disposed) return

      waitTimer = setInterval(() => {
        if (bootstrapping()) {
          void refresh(false)
        }
      }, 2500)

      if (props.autoBootstrap && init && !init.inProgress) {
        const lm = init.provs.find((p) => p.id === "lmstudio")
        const needsGpu = !init.wStat?.reachable
        const needsLm = lm && !lm.online && (lm.cli_available || lm.models.length > 0)
        if (needsGpu || needsLm) {
          void runSmartBootstrap(true)
        }
      }
    })()
  })

  const unloadAsrModel = async (asrModelId?: string) => {
    setInlineError(null)
    setBusyKey(`asr-unload:${asrModelId ?? "all"}`)
    try {
      const r = await daemon.asrUnload(asrModelId)
      await refresh(false)
      if (r.ok && r.data?.ok) {
        props.onToast("Speech model unloaded & GPU VRAM freed")
      } else {
        setInlineError({
          title: "Speech model unload failed",
          detail: r.data?.error ?? "Worker unreachable",
        })
      }
    } finally {
      setBusyKey(null)
    }
  }

  const loadAsrModel = async (asrModelId: string) => {
    setInlineError(null)
    setBusyKey(`asr-load:${asrModelId}`)
    try {
      props.onToast(`Loading ${asrModelId} into GPU VRAM...`)
      const r = await daemon.asrLoad(asrModelId)
      await refresh(false)
      if (r.ok && r.data?.ok) {
        const ms = Number((r.data.outputs as Record<string, unknown> | undefined)?.elapsed_ms ?? 0)
        props.onToast(`${asrModelId} loaded into GPU VRAM (${ms}ms)`)
      } else {
        setInlineError({
          title: `Speech model '${asrModelId}' failed to load`,
          detail: r.data?.error ?? "ASR model load failed — inspect integrity in Speech Model Picker",
        })
      }
    } finally {
      setBusyKey(null)
    }
  }

  const loadLocalLlm = async (prov: DiscoveredLocalProvider, model: DiscoveredLocalModel) => {
    setInlineError(null)
    setBusyKey(`llm-load:${prov.id}:${model.id}`)
    try {
      props.onToast(
        prov.id === "lmstudio" && (!prov.online || !model.loaded)
          ? `Loading ${model.display_name || model.id} into LM Studio GPU...`
          : `Selecting ${model.display_name || model.id}...`,
      )
      const res = await daemon.localProviderConnect({
        provider_id: prov.id,
        base_url: prov.base_url,
        model: model.id,
        auto_load: true,
      })
      await refresh(false)
      if (res.ok && res.data?.ok) {
        if (res.data.warning) {
          setInlineError({ title: `${prov.name} warning`, detail: res.data.warning })
        } else {
          props.onToast(`${prov.name} loaded → ${model.display_name || model.id}`)
        }
      } else {
        setInlineError({
          title: `Failed to load ${model.display_name || model.id}`,
          detail: res.data?.error ?? "Could not connect to local model server",
        })
      }
    } finally {
      setBusyKey(null)
    }
  }

  const unloadLocalLlm = async (prov: DiscoveredLocalProvider, modelId: string) => {
    setInlineError(null)
    setBusyKey(`llm-unload:${prov.id}:${modelId}`)
    try {
      const res = await daemon.localProviderUnload({ provider_id: prov.id, model: modelId })
      await refresh(false)
      if (res.ok && res.data?.ok) {
        props.onToast(`Unloaded ${modelId} — GPU VRAM freed`)
      } else {
        setInlineError({
          title: `Failed to unload ${modelId}`,
          detail: res.data?.error ?? "Unload command failed",
        })
      }
    } finally {
      setBusyKey(null)
    }
  }

  const testTranslation = async (prov: DiscoveredLocalProvider, modelId: string) => {
    setInlineError(null)
    setTestingId(`${prov.id}:${modelId}`)
    const t0 = performance.now()
    try {
      const res = await daemon.translate({
        provider_id: prov.id,
        model: modelId,
        text: "The movie is about to begin, enjoy!",
        source_lang: "en",
        target_lang: "fa",
      })
      const ms = Math.round(performance.now() - t0)
      if (res.ok && res.data?.translation) {
        setTestResult(`${res.data.translation} (${ms}ms)`)
        props.onToast(`${prov.name} OK · ${ms}ms`)
      } else {
        setInlineError({
          title: `Translation test failed (${prov.name})`,
          detail: res.data?.error ?? "No response from local server",
        })
      }
    } finally {
      setTestingId(null)
    }
  }

  const openPicker = (view: "compare" | "all") => {
    setPickerView(view)
    setPickerOpen(true)
  }

  const lmProvider = () => providers().find((p) => p.id === "lmstudio")
  const localGgufProvider = () => providers().find((p) => p.id === "local-gguf")
  const otherProviders = () => providers().filter((p) => p.id !== "lmstudio" && p.id !== "local-gguf")

  const activeAsrId = () => pipeCfg()?.asr_model || "qwen3_asr06_b"
  const activeAsrMeta = createMemo(() => verifiedAsr().find((v) => v.id === activeAsrId()))
  const incompleteModels = createMemo(() => verifiedAsr().filter((v) => v.status === "incomplete"))
  const verifiedCount = createMemo(() => verifiedAsr().filter((v) => v.status === "verified").length)

  const gpuReady = () => Boolean(workerStat()?.reachable)
  const vadLoaded = () => Boolean(workerStat()?.health?.vad_loaded || workerStat()?.vad_loaded)
  const lmReady = () => Boolean(lmProvider()?.online)
  const localGgufReady = () => Boolean(localGgufProvider()?.online)
  const anyLocalLlmReady = () => lmReady() || localGgufReady() || otherProviders().some((p) => p.online)
  const loadedAsrList = () => workerStat()?.health?.loaded_models ?? []
  const activeAsrLoaded = () => loadedAsrList().some((x) => x.includes(activeAsrId()))

  return (
    <div class="sv-hex-stack">
      {/* Structured Error Banner */}
      <Show when={inlineError()}>
        {(err) => (
          <div class={`${glassClass("coral", { still: true })} sv-inline-error`} role="alert">
            <div class="sv-inline-error__body">
              <strong>{err().title}</strong>
              <p class="sv-muted sv-mono" style={{ margin: "3px 0 0", "word-break": "break-word" }}>
                {err().detail}
              </p>
            </div>
            <button
              type="button"
              class="sv-banner-close"
              aria-label="Dismiss error"
              onClick={() => setInlineError(null)}
            >
              <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round">
                <path d="M18 6 6 18M6 6l12 12" />
              </svg>
            </button>
          </div>
        )}
      </Show>

      {/* 1. UNIFIED LOCAL ENGINE STATUS & MEMORY CARD */}
      <div class="sv-hex-section">
        <span class="sv-hex-label">{props.t("loc_sec_status")}</span>
        <div class="sv-group-card">
          <div class="sv-list-row">
            <div class="sv-list-row__main">
              <div class="sv-row" style={{ gap: "8px" }}>
                <span
                  class={`sv-status-dot ${
                    bootstrapping()
                      ? "is-booting"
                      : gpuReady() && anyLocalLlmReady()
                        ? "is-live"
                        : gpuReady() || anyLocalLlmReady()
                          ? "is-ready"
                          : ""
                  }`}
                />
                <strong>
                  {bootstrapping()
                    ? props.t("loc_starting")
                    : gpuReady() && anyLocalLlmReady()
                      ? props.t("loc_ready")
                      : gpuReady() || anyLocalLlmReady()
                        ? props.t("loc_partial")
                        : props.t("loc_idle")}
                </strong>
              </div>
              <span class="sv-muted">
                Native Rust · transcribe.cpp
                {workerStat()?.health?.backend ? ` (${workerStat()?.health?.backend.toUpperCase()})` : ""}
                {vadLoaded() ? " · Silero VAD v6.2" : ""}
                {localGgufReady()
                  ? ` · llama-server (${localGgufProvider()?.active_model || props.t("status_online")})`
                  : lmReady()
                    ? ` · ${props.t("loc_lm_online")}`
                    : ` · ${props.t("loc_lm_standby")}`}
              </span>
            </div>
            <div class="sv-list-row__action">
              <button
                type="button"
                disabled={scanning()}
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void refresh(true)}
              >
                {scanning() ? props.t("loc_refreshing") : props.t("local_rescan")}
              </button>
              <button
                type="button"
                disabled={bootstrapping()}
                class={`${glassClass(gpuReady() && lmReady() ? "green" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void runSmartBootstrap(false)}
              >
                {bootstrapping() ? props.t("loc_starting_btn") : gpuReady() && lmReady() ? props.t("loc_ready_btn") : props.t("loc_auto_connect")}
              </button>
            </div>
          </div>

        </div>
      </div>

      {/* 2. UNIFIED HEX-STYLE SPEECH MODEL ROW (SINGLE CLEAN ENTRY POINT TO COMPARISON & INTEGRITY PICKER) */}
      <div class="sv-hex-section">
        <div class="sv-hex-section__head">
          <span class="sv-hex-label">{props.t("loc_sec_asr")}</span>
          <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
            {verifiedCount()} {props.t("loc_verified_on_disk")}
          </span>
        </div>

        <div class="sv-group-card">
          <div class="sv-list-row sv-list-row--interactive" onClick={() => openPicker("compare")}>
            <div class="sv-list-row__main">
              <div class="sv-row" style={{ gap: "8px" }}>
                <strong>{props.t("pipe_speech_model")}</strong>
                <Show when={activeAsrLoaded()}>
                  <span class="sv-mini-tag is-green">● {props.t("loc_in_vram")}</span>
                </Show>
                <Show when={!activeAsrLoaded() && activeAsrMeta()?.status === "verified"}>
                  <span class="sv-mini-tag is-green">✓ {props.t("loc_verified")}</span>
                </Show>
                <Show when={activeAsrMeta()?.status === "incomplete"}>
                  <span class="sv-mini-tag is-coral">⚠ {props.t("loc_incomplete")}</span>
                </Show>
              </div>
              <span class="sv-muted">
                {activeAsrMeta()?.description || props.t("loc_asr_fallback_desc")}
              </span>
            </div>

            <div
              class="sv-list-row__action"
              onClick={(e) => e.stopPropagation()}
            >
              <Show
                when={activeAsrLoaded()}
                fallback={
                  <Show when={activeAsrMeta()?.status === "verified"}>
                    <button
                      type="button"
                      disabled={Boolean(busyKey())}
                      class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={() => void loadAsrModel(activeAsrId())}
                    >
                      {busyKey() === `asr-load:${activeAsrId()}` ? props.t("loc_loading") : props.t("loc_load")}
                    </button>
                  </Show>
                }
              >
                <button
                  type="button"
                  disabled={Boolean(busyKey())}
                  class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => void unloadAsrModel(activeAsrId())}
                >
                  {busyKey() === `asr-unload:${activeAsrId()}` ? "..." : props.t("loc_unload")}
                </button>
              </Show>

              <button
                type="button"
                class="sv-row-picker-trigger"
                onClick={() => openPicker("compare")}
              >
                <span dir="ltr">{activeAsrMeta()?.name || activeAsrId()}</span>
                <span class="sv-chevron">›</span>
              </button>
            </div>
          </div>

          {/* Automatic Integrity Alert Row — only shown when a broken/partial download exists on disk! */}
          <Show when={incompleteModels().length > 0}>
            <div class="sv-list-row sv-list-row--warn">
              <div class="sv-list-row__main">
                <span class="sv-diag-warn-text">
                  ⚠ {incompleteModels().length}{" "}
                  {props.t("loc_incomplete_detected") === "incomplete model download detected" && incompleteModels().length !== 1
                    ? "incomplete model downloads detected"
                    : props.t("loc_incomplete_detected")}{" "}
                  (
                  {incompleteModels()
                    .map((m) => `${m.name} · ${formatBytes(m.size_bytes_on_disk)}`)
                    .join(", ")}
                  )
                </span>
              </div>
              <button
                type="button"
                class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => openPicker("all")}
              >
                {props.t("loc_inspect_repair")}
              </button>
            </div>
          </Show>
        </div>
      </div>

      {/* 2.5 BUILT-IN LOCAL GGUF MODELS (llama-server — direct Vulkan/CPU, no external app!) */}
      <Show when={(localGgufProvider()?.models.length ?? 0) > 0 || localGgufReady()}>
        <div class="sv-hex-section">
          <div class="sv-hex-section__head">
            <span class="sv-hex-label">{props.t("loc_sec_builtin_gguf")}</span>
            <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
              {localGgufReady()
                ? `${props.t("status_online")} · ${localGgufProvider()?.latency_ms ?? 1}ms`
                : localGgufProvider()?.cli_available
                  ? props.t("rt_bundled")
                  : "llama-server"}
            </span>
          </div>

          <div class="sv-group-card">
            <For each={localGgufProvider()?.models ?? []}>
              {(m) => {
                const prov = () => localGgufProvider()!
                const isSelected = () =>
                  pipeCfg()?.translation_provider_id === "local-gguf" &&
                  pipeCfg()?.translation_model.toLowerCase() === m.id.toLowerCase()
                const isLoaded = () => prov().online && Boolean(m.loaded)
                const isLiveInUse = () => isSelected() && isLoaded()
                const isLoading = () => busyKey() === `llm-load:local-gguf:${m.id}`
                const isUnloading = () => busyKey() === `llm-unload:local-gguf:${m.id}`
                const isTesting = () => testingId() === `local-gguf:${m.id}`
                const metaParts = [m.quantization, formatBytes(m.size_bytes)].filter(Boolean)

                return (
                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <div class="sv-row" style={{ gap: "7px", "flex-wrap": "wrap" }}>
                        <strong>{m.display_name || m.id}</strong>
                        <Show when={isLoaded()}>
                          <span class="sv-mini-tag is-green">● {props.t("loc_in_vram")}</span>
                        </Show>
                        <Show when={!isLoaded()}>
                          <span class="sv-mini-tag is-teal">GGUF</span>
                        </Show>
                      </div>
                      <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                        {m.id}
                        {metaParts.length > 0 ? ` · ${metaParts.join(" · ")}` : ""}
                        {isLoaded() && prov().hint ? ` · ${prov().hint}` : ""}
                      </span>
                    </div>
                    <div class="sv-list-row__action">
                      <Show when={isLoaded()}>
                        <button
                          type="button"
                          disabled={isTesting()}
                          class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void testTranslation(prov(), m.id)}
                        >
                          {isTesting() ? props.t("loc_testing") : props.t("local_test")}
                        </button>
                      </Show>
                      <Show
                        when={isLiveInUse()}
                        fallback={
                          <button
                            type="button"
                            disabled={Boolean(busyKey())}
                            class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                            onClick={() => void loadLocalLlm(prov(), m)}
                          >
                            {isLoading() ? props.t("loc_loading") : isLoaded() ? props.t("loc_use") : props.t("loc_load_use")}
                          </button>
                        }
                      >
                        <span class="sv-in-use">
                          <span class="sv-status-dot is-live" />
                          {props.t("loc_in_use")}
                        </span>
                      </Show>
                      <Show when={isLoaded()}>
                        <button
                          type="button"
                          disabled={Boolean(busyKey())}
                          class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void unloadLocalLlm(prov(), m.id)}
                        >
                          {isUnloading() ? "..." : props.t("loc_unload")}
                        </button>
                      </Show>
                    </div>
                  </div>
                )
              }}
            </For>
          </div>
        </div>
      </Show>

      {/* 3. TRANSLATION MODELS FOUND ON THIS COMPUTER (LM STUDIO) */}
      <div class="sv-hex-section">
        <div class="sv-hex-section__head">
          <span class="sv-hex-label">{props.t("loc_sec_lmstudio")}</span>
          <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
            {lmReady()
              ? `${props.t("status_online")} · ${lmProvider()?.latency_ms ?? 1}ms`
              : lmProvider()?.cli_available
                ? props.t("loc_lms_ready")
                : "Port 1234"}
          </span>
        </div>

        <div class="sv-group-card">
          <Show
            when={(lmProvider()?.models.length ?? 0) > 0}
            fallback={
              <div class="sv-list-row">
                <div class="sv-list-row__main">
                  <strong>{props.t("loc_no_lm_models")}</strong>
                  <span class="sv-muted">
                    {props.t("loc_no_lm_models_desc")}
                  </span>
                </div>
              </div>
            }
          >
            <For each={lmProvider()?.models ?? []}>
              {(m) => {
                const prov = () => lmProvider()!
                const isSelected = () =>
                  pipeCfg()?.translation_provider_id === "lmstudio" && pipeCfg()?.translation_model === m.id
                // If `/v1/models` confirmed server is online while `/api/v0/models` briefly timed out during
                // active inference (`loaded == null`), preserve active model as loaded instead of flashing "Load"!
                const isLoaded = () => prov().online && (m.loaded === true || (m.loaded == null && isSelected()))
                const isLiveInUse = () => isSelected() && isLoaded()
                const isLoading = () => busyKey() === `llm-load:lmstudio:${m.id}`
                const isUnloading = () => busyKey() === `llm-unload:lmstudio:${m.id}`
                const isTesting = () => testingId() === `lmstudio:${m.id}`
                const metaParts = [m.quantization, m.params, formatBytes(m.size_bytes)].filter(Boolean)

                return (
                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <div class="sv-row" style={{ gap: "7px" }}>
                        <strong>{m.display_name || m.id}</strong>
                        <Show when={isLoaded()}>
                          <span class="sv-mini-tag is-green">● {props.t("loc_in_vram")}</span>
                        </Show>
                      </div>
                      <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                        {m.id}
                        {metaParts.length > 0 ? ` · ${metaParts.join(" · ")}` : ""}
                      </span>
                    </div>
                    <div class="sv-list-row__action">
                      <Show when={isLoaded()}>
                        <button
                          type="button"
                          disabled={isTesting()}
                          class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void testTranslation(prov(), m.id)}
                        >
                          {isTesting() ? props.t("loc_testing") : props.t("local_test")}
                        </button>
                      </Show>
                      <Show
                        when={isLiveInUse()}
                        fallback={
                          <button
                            type="button"
                            disabled={Boolean(busyKey())}
                            class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                            onClick={() => void loadLocalLlm(prov(), m)}
                          >
                            {isLoading() ? props.t("loc_loading") : isLoaded() ? props.t("loc_use") : props.t("loc_load_use")}
                          </button>
                        }
                      >
                        <span class="sv-in-use">
                          <span class="sv-status-dot is-live" />
                          {props.t("loc_in_use")}
                        </span>
                      </Show>
                      <Show when={isLoaded()}>
                        <button
                          type="button"
                          disabled={Boolean(busyKey())}
                          class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void unloadLocalLlm(prov(), m.id)}
                        >
                          {isUnloading() ? "..." : props.t("loc_unload")}
                        </button>
                      </Show>
                    </div>
                  </div>
                )
              }}
            </For>
          </Show>
        </div>

        <Show when={testResult()}>
          <div class="sv-test-out sv-bidi" dir="auto">
            {testResult()}
          </div>
        </Show>
      </div>

      {/* 4. OTHER LOCAL SERVERS (COLLAPSED BY DEFAULT UNLESS ONLINE) */}
      <div class="sv-hex-section">
        <div class="sv-hex-section__head">
          <span class="sv-hex-label">{props.t("loc_sec_other")}</span>
          <button
            type="button"
            class="sv-link-btn"
            onClick={() => setShowOtherServers((v) => !v)}
          >
            {showOtherServers() ? props.t("hub_hide") : props.t("loc_configure_url")}
          </button>
        </div>

        <Show when={showOtherServers()}>
          <div class="sv-group-card">
            <For each={otherProviders()}>
              {(prov) => (
                <div class="sv-list-row">
                  <div class="sv-list-row__main">
                    <div class="sv-row" style={{ gap: "7px" }}>
                      <span class={`sv-status-dot ${prov.online ? "is-live" : ""}`} />
                      <strong>{prov.name}</strong>
                      <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                        {prov.base_url}
                      </span>
                    </div>
                    <Show when={prov.models.length > 0} fallback={<span class="sv-muted">{prov.hint}</span>}>
                      <div class="sv-model-chips" style={{ "margin-top": "4px" }}>
                        <For each={prov.models}>
                          {(m) => (
                            <button
                              type="button"
                              disabled={Boolean(busyKey())}
                              class={`sv-model-chip ${glassClass(
                                pipeCfg()?.translation_provider_id === prov.id && pipeCfg()?.translation_model === m.id
                                  ? "mint"
                                  : "white",
                                { button: true, ripple: true },
                              )}`}
                              onClick={() => void loadLocalLlm(prov, m)}
                            >
                              <span class="sv-mono" dir="ltr">{m.id}</span>
                            </button>
                          )}
                        </For>
                      </div>
                    </Show>
                  </div>
                  <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                    {prov.online ? `${prov.latency_ms ?? 1}ms` : props.t("status_offline")}
                  </span>
                </div>
              )}
            </For>

            <Show when={showOtherServers()}>
              <div class="sv-list-row">
                <input
                  class="sv-input sv-mono"
                  dir="ltr"
                  aria-label={props.t("loc_custom_ep_ph")}
                  style={{ flex: "1", "min-height": "34px", padding: "5px 10px", "text-align": "left" }}
                  placeholder={props.t("loc_custom_ep_ph")}
                  value={customUrl()}
                  onInput={(e) => setCustomUrl(e.currentTarget.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      e.preventDefault()
                      void refresh(true)
                    }
                  }}
                />
                <button
                  type="button"
                  class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => void refresh(true)}
                >
                  {props.t("loc_scan")}
                </button>
              </div>
            </Show>
          </div>
        </Show>
      </div>

      {/* Unified Hex-style Speech Model Comparison & Integrity Modal */}
      <Show when={pickerOpen()}>
        <SpeechModelPickerModal
          t={props.t}
          open={pickerOpen()}
          initialView={pickerView()}
          initialLang={pipeCfg()?.asr_language || "auto"}
          loadedModels={loadedAsrList()}
          activeModelId={activeAsrId()}
          onClose={() => setPickerOpen(false)}
          onChanged={() => void refresh(false)}
          onToast={props.onToast}
        />
      </Show>
    </div>
  )
}
