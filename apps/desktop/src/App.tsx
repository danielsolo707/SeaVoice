import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import {
  applyMode,
  applyTheme,
  foley,
  glassClass,
  initSeaGlassRuntime,
  restoreSavedTheme,
  type ModeId,
  type ThemeId,
} from "@seavoice/sea-glass-kit"
import type { ComputeTier } from "@seavoice/protocol"
import { isRtl, STRINGS, type LangCode } from "./i18n/index.js"
import {
  daemon,
  getShutdownSummary,
  markExitHandlerReady,
  quitAppCompletely,
  type PipelineConfig,
  type ShutdownSummary,
} from "./lib/daemon.js"
import { SettingsModal, type SettingsTab } from "./components/SettingsModal.js"
import { StartupSplash, type BootStep } from "./components/StartupSplash.js"
import { FirstRunWizard, FIRST_RUN_KEY } from "./components/FirstRunWizard.js"
import { ExitConfirmModal } from "./components/ExitConfirmModal.js"
import { LiveWorkspace } from "./workspaces/LiveWorkspace.js"
import { ComputeHubWorkspace } from "./workspaces/ComputeHubWorkspace.js"
import { formatRouteLabel } from "./components/providers/format.js"

type WorkspaceId = "live" | "hub"

export function App() {
  const params = new URLSearchParams(window.location.search)
  const qRoom = params.get("room")
  const qMode = params.get("mode")
  const qLang = params.get("lang")
  const qWs = params.get("ws")
  const qTier = params.get("tier")

  const saved = restoreSavedTheme()
  const initTheme: ThemeId = qRoom === "sea" || qRoom === "dune" || qRoom === "mineral" ? qRoom : saved.theme
  const initMode: ModeId = qMode === "day" || qMode === "dusk" ? qMode : saved.mode
  const savedLang = typeof localStorage !== "undefined" ? localStorage.getItem("seavoice_ui_lang") : null
  const initLang: LangCode =
    qLang === "en" || qLang === "fa" || qLang === "zh"
      ? qLang
      : savedLang === "en" || savedLang === "fa" || savedLang === "zh"
        ? savedLang
        : "en"
  const initWs: WorkspaceId = qWs === "hub" ? "hub" : "live"
  const initTier: ComputeTier = qTier === "cloud-api" ? "cloud-api" : "local"

  const [theme, setTheme] = createSignal<ThemeId>(initTheme)
  const [mode, setMode] = createSignal<ModeId>(initMode)
  const [lang, setLangSignal] = createSignal<LangCode>(initLang)
  const setLang = (next: LangCode) => {
    setLangSignal(next)
    try {
      localStorage.setItem("seavoice_ui_lang", next)
    } catch {
      /* ignore storage errors */
    }
    if (typeof document !== "undefined") {
      document.documentElement.lang = next
      document.documentElement.dir = isRtl(next) ? "rtl" : "ltr"
    }
  }
  const [soundOn, setSoundOn] = createSignal(foley.isEnabled())
  const [workspace, setWorkspace] = createSignal<WorkspaceId>(initWs)
  const [activeTier, setActiveTier] = createSignal<ComputeTier>(initTier)
  const [hubLocalTab, setHubLocalTab] = createSignal<"engines" | "manager">("engines")
  const [settingsOpen, setSettingsOpen] = createSignal(false)
  const [settingsTab, setSettingsTab] = createSignal<SettingsTab>("pipeline")
  const [pipeSummary, setPipeSummary] = createSignal<PipelineConfig | null>(null)
  const [localOnline, setLocalOnline] = createSignal(false)
  const [localStarting, setLocalStarting] = createSignal(false)
  const [splashVisible, setSplashVisible] = createSignal(true)
  const [splashError, setSplashError] = createSignal<string | null>(null)
  const [bootSteps, setBootSteps] = createSignal<BootStep[]>([
    { id: "daemon", label: STRINGS[initLang].boot_daemon_label ?? "SeaVoice Engine", detail: STRINGS[initLang].boot_daemon_connecting ?? "Connecting to local daemon...", state: "loading" },
    { id: "asr", label: STRINGS[initLang].boot_asr_label ?? "Local Speech Recognition", detail: STRINGS[initLang].boot_asr_preparing ?? "Waiting for engine...", state: "pending" },
    { id: "llm", label: STRINGS[initLang].boot_llm_label ?? "LM Studio Translator", detail: STRINGS[initLang].boot_llm_preparing ?? "Waiting for engine...", state: "pending" },
  ])
  const [toast, setToast] = createSignal<string | null>(null)
  const [wizardVisible, setWizardVisible] = createSignal(false)
  const [exitOpen, setExitOpen] = createSignal(false)
  const [exitBusy, setExitBusy] = createSignal(false)
  const [exitSummary, setExitSummary] = createSignal<ShutdownSummary | null>(null)
  let toastTimer: ReturnType<typeof setTimeout> | undefined

  if (qRoom) applyTheme(initTheme)
  if (qMode) applyMode(initMode)

  const t = (key: string) => STRINGS[lang()][key] ?? STRINGS.en[key] ?? key

  const showToast = (msg: string) => {
    setToast(msg)
    if (toastTimer) clearTimeout(toastTimer)
    toastTimer = setTimeout(() => setToast(null), 3600)
  }

  const applyPipelineConfig = (cfg: PipelineConfig) => {
    const prev = pipeSummary()
    setPipeSummary(cfg)
    // Only follow the persisted pipeline's tier when the translation route itself changes.
    // Passive refreshes (Live mount, status polling) return the same config and must not
    // yank the user back to the Local tab while they are browsing the Cloud APIs tab.
    const routeChanged =
      !prev ||
      prev.translation_tier !== cfg.translation_tier ||
      prev.translation_provider_id !== cfg.translation_provider_id ||
      prev.translation_model !== cfg.translation_model
    if (routeChanged) {
      setActiveTier(cfg.translation_tier === "cloud-api" ? "cloud-api" : "local")
    }
  }

  const openSettings = (initial: SettingsTab = "pipeline") => {
    setSettingsTab(initial)
    setSettingsOpen(true)
    foley.glassTap()
  }

  createEffect(() => {
    const rtl = isRtl(lang())
    document.documentElement.lang = lang()
    document.documentElement.dir = rtl ? "rtl" : "ltr"
  })

  const setStep = (id: string, patch: Partial<BootStep>) => {
    setBootSteps((prev) => prev.map((s) => (s.id === id ? { ...s, ...patch } : s)))
  }

  const runStartupSequence = async () => {
    setSplashVisible(true)
    setSplashError(null)
    setBootSteps([
      { id: "daemon", label: t("boot_daemon_label"), detail: t("boot_daemon_connecting"), state: "loading" },
      { id: "asr", label: t("boot_asr_label"), detail: t("boot_asr_preparing"), state: "pending" },
      { id: "llm", label: t("boot_llm_label"), detail: t("boot_llm_preparing"), state: "pending" },
    ])

    let daemonOk = false
    for (let i = 0; i < 20; i++) {
      const h = await daemon.health()
      if (h?.ok) {
        daemonOk = true
        break
      }
      await new Promise((r) => setTimeout(r, 300))
    }
    if (!daemonOk) {
      setStep("daemon", { state: "error", detail: t("boot_daemon_offline") })
      setSplashVisible(false)
      return
    }
    setStep("daemon", { state: "done", detail: t("boot_daemon_connected") })

    const [cfg, provRes, wRes] = await Promise.all([
      daemon.pipelineGet(),
      daemon.localProviders(),
      daemon.workerStatus(),
    ])
    if (cfg) {
      applyPipelineConfig(cfg)
    }

    const needLocalAsr = (cfg?.asr_tier ?? "local") === "local"
    const transTier = cfg?.translation_tier ?? "local"
    const transPid = cfg?.translation_provider_id ?? "lmstudio"
    const needLocalLm = transTier === "local" && transPid === "lmstudio"
    const needLocalGguf = transTier === "local" && transPid === "local-gguf"
    const nonLmLocalTrans = transTier === "local" && transPid !== "lmstudio" && transPid !== "local-gguf"

    if (!needLocalAsr && !needLocalLm && !needLocalGguf) {
      setStep("asr", { state: "done", detail: `Cloud ASR (${cfg?.asr_provider_id ?? "cloud"})` })
      setStep("llm", {
        state: "done",
        detail: nonLmLocalTrans
          ? `Local MT (${transPid})`
          : `Cloud MT (${transPid})`,
      })
      setLocalOnline(false)
      setTimeout(() => setSplashVisible(false), 350)
      return
    }

    const lm = provRes?.providers?.find((p) => p.id === "lmstudio")
    const lg = provRes?.providers?.find((p) => p.id === "local-gguf")
    const asrAlreadyLoaded = !needLocalAsr || (wRes?.health?.loaded_models?.length ?? 0) > 0
    const lmAlreadyLoaded =
      (!needLocalLm && !needLocalGguf) ||
      (needLocalLm && Boolean(lm?.online && lm.models.some((m) => m.loaded))) ||
      (needLocalGguf && Boolean(lg?.online && lg.models.some((m) => m.loaded)))

    if (!needLocalLm && !needLocalGguf) {
      setLocalOnline(false)
    }

    if (asrAlreadyLoaded && lmAlreadyLoaded) {
      setStep("asr", {
        state: "done",
        detail: needLocalAsr
          ? `${wRes?.health?.gpu_name ?? "GPU"} · ${wRes?.health?.loaded_models?.join(", ")}`
          : `Cloud ASR (${cfg?.asr_provider_id ?? "cloud"})`,
      })
      setStep("llm", {
        state: "done",
        detail: needLocalLm
          ? `LM Studio · ${cfg?.translation_model || lm?.models[0]?.id || "ready"}`
          : nonLmLocalTrans
            ? `Local MT (${transPid})`
            : `Cloud MT (${transPid})`,
      })
      if (needLocalLm) setLocalOnline(true)
      setTimeout(() => setSplashVisible(false), 350)
      return
    }

    setStep("asr", {
      state: asrAlreadyLoaded ? "done" : "loading",
      detail: !needLocalAsr
        ? `Cloud ASR (${cfg?.asr_provider_id ?? "cloud"})`
        : asrAlreadyLoaded
          ? `${wRes?.health?.gpu_name ?? "GPU"} · ${wRes?.health?.loaded_models?.join(", ")}`
          : t("boot_asr_loading"),
    })
    setStep("llm", {
      state: lmAlreadyLoaded ? "done" : "loading",
      detail: !needLocalLm
        ? nonLmLocalTrans
          ? `Local MT (${transPid})`
        : `Cloud MT (${transPid})`
        : lmAlreadyLoaded
          ? `LM Studio · ${cfg?.translation_model || "ready"}`
          : t("boot_llm_starting"),
    })

    setLocalStarting(true)
    try {
      const boot = await daemon.localBootstrap({
        start_gpu_worker: needLocalAsr && !asrAlreadyLoaded,
        start_lmstudio: needLocalLm && !lmAlreadyLoaded,
      })
      if (boot.ok && boot.data) {
        if (boot.data.config) applyPipelineConfig(boot.data.config)
        const wh = boot.data.worker_health
        const loadedAsr = wh?.loaded_models?.join(", ") || boot.data.config?.asr_model || "ready"
        const asrOk = !needLocalAsr || asrAlreadyLoaded || Boolean(boot.data.gpu_worker_ready)
        const llmOk = !needLocalLm || lmAlreadyLoaded || Boolean(boot.data.lmstudio_ready)
        setStep("asr", {
          state: asrOk ? "done" : "error",
          detail: !needLocalAsr
            ? `Cloud ASR (${cfg?.asr_provider_id ?? "cloud"})`
            : asrOk
              ? `${wh?.gpu_name ?? wRes?.health?.gpu_name ?? "Local Engine"} · ${loadedAsr}`
              : t("boot_asr_missing"),
        })
        setStep("llm", {
          state: llmOk ? "done" : "error",
          detail: !needLocalLm
            ? nonLmLocalTrans
              ? `Local MT (${transPid})`
              : `Cloud MT (${transPid})`
            : llmOk
              ? `LM Studio · ${boot.data.lmstudio_model || cfg?.translation_model || "loaded"}`
              : t("boot_llm_offline"),
        })
        if (needLocalLm) setLocalOnline(Boolean(boot.data.lmstudio_ready || lmAlreadyLoaded))
        if (boot.data.warnings && boot.data.warnings.length > 0) {
          // Don't trap the user behind a blurred splash screen if at least one active engine is ready;
          // let them enter immediately with a clear toast pointing to Local AI setup.
          if (asrOk || llmOk) {
            setSplashVisible(false)
            showToast(boot.data.warnings[0] ?? "Open Local AI to finish setup")
          } else {
            setSplashError(boot.data.warnings.join(" | "))
          }
        } else {
          setTimeout(() => setSplashVisible(false), 450)
        }
      } else {
        setSplashError("Local AI bootstrap returned an error.")
      }
    } finally {
      setLocalStarting(false)
    }
  }

  const syncLocalStatus = async () => {
    const [cfg, provRes, wRes] = await Promise.all([
      daemon.pipelineGet(),
      daemon.localProviders(),
      daemon.workerStatus(),
    ])
    if (cfg) {
      // Status polling must only refresh the summary; never override the user's
      // active Local / Cloud APIs tab selection.
      setPipeSummary(cfg)
    }
    const pid = cfg?.translation_provider_id ?? "lmstudio"
    const activeProv = provRes?.providers?.find((p) => p.id === pid)
    const lmOnline = Boolean(activeProv?.online)
    setLocalOnline(lmOnline)
    // Clear any stale `localStarting` flag as soon as backend reports bootstrap is not running
    // or models are already loaded and ready!
    const asrLoaded = (wRes?.health?.loaded_models?.length ?? 0) > 0
    if (provRes && !provRes.bootstrap_in_progress) {
      setLocalStarting(false)
    } else if (asrLoaded && lmOnline) {
      setLocalStarting(false)
    }
  }

  const maybeShowFirstRunWizard = async () => {
    if (localStorage.getItem(FIRST_RUN_KEY)) return
    const vault = await daemon.vaultList()
    if (vault && vault.connected.length > 0) {
      localStorage.setItem(FIRST_RUN_KEY, "1")
      return
    }
    setWizardVisible(true)
  }

  onMount(() => {
    const teardown = initSeaGlassRuntime()
    onCleanup(teardown)
    const onCloseRequested = async () => {
      const summary = await getShutdownSummary()
      setExitSummary(summary)
      setExitBusy(false)
      setExitOpen(true)
    }
    const closeListener = () => void onCloseRequested()
    window.addEventListener("seavoice-close-requested", closeListener)
    void markExitHandlerReady()
    onCleanup(() => window.removeEventListener("seavoice-close-requested", closeListener))
    void runStartupSequence().then(() => maybeShowFirstRunWizard())
    const statusPoll = setInterval(() => void syncLocalStatus(), 10000)
    onCleanup(() => clearInterval(statusPoll))
  })

  const navItems: ReadonlyArray<{
    id: WorkspaceId
    labelKey: string
    slot: "mint" | "blue"
  }> = [
    { id: "live", labelKey: "ws_live", slot: "mint" },
    { id: "hub", labelKey: "ws_hub", slot: "blue" },
  ]

  const engineChipLabel = () => {
    const cfg = pipeSummary()
    if (localStarting() && !localOnline() && cfg?.translation_tier !== "cloud-api") {
      return `${t("tier_local")} · ${t("status_starting")}`
    }
    if (cfg?.translation_provider_id === "local-gguf") {
      if (!localOnline()) return `GGUF · ${cfg.translation_model || t("status_offline")}`
      return `GGUF · ${cfg.translation_model || "llama-server"}`
    }
    if (cfg?.translation_provider_id === "lmstudio") {
      if (!localOnline()) return `LM Studio · ${t("status_offline")}`
      return `LM Studio${cfg.translation_model ? ` · ${cfg.translation_model}` : ""}`
    }
    if (cfg?.translation_provider_id === "ollama") {
      if (!localOnline()) return `Ollama · ${t("status_offline")}`
      return `Ollama${cfg.translation_model ? ` · ${cfg.translation_model}` : ""}`
    }
    if (cfg?.translation_provider_id && cfg?.translation_model) {
      return formatRouteLabel(cfg.translation_provider_id, cfg.translation_model)
    }
    return activeTier() === "local" ? t("tier_local") : t("tier_cloud_api")
  }

  return (
    <div class="sv-shell">
      {/* Focused Sea Glass topbar — strictly Live Translate + Models & Settings */}
      <header class="sv-topbar">
        <div class="sv-brand">
          <div class={`${glassClass("mint", { still: true })} sv-brand__mark`} aria-hidden="true">
            SV
          </div>
          <h1 class="sv-brand__title">SeaVoice</h1>
        </div>

        <nav class="sv-nav-center" aria-label="Primary Views">
          <div class={`${glassClass("white")} sv-nav-pills`}>
            <For each={navItems}>
              {(item) => {
                const active = () => workspace() === item.id
                return (
                  <button
                    type="button"
                    aria-current={active() ? "page" : undefined}
                    class={`sv-nav-btn ${
                      active() ? `${glassClass(item.slot, { button: true, ripple: true })} is-active` : ""
                    }`}
                    onClick={() => {
                      setWorkspace(item.id)
                      foley.puckGlide()
                    }}
                  >
                    {t(item.labelKey)}
                  </button>
                )
              }}
            </For>
          </div>
        </nav>

        <div class="sv-controls-row">
          <button
            type="button"
            class={`${glassClass(
              localStarting()
                ? "amber"
                : activeTier() === "local"
                  ? localOnline()
                    ? "mint"
                    : "gray"
                  : "blue",
              { button: true, ripple: true },
            )} g-btn g-btn--sm sv-status-chip`}
            title={t("ws_hub")}
            onClick={() => {
              const tier = pipeSummary()?.translation_tier === "cloud-api" ? "cloud-api" : "local"
              setActiveTier(tier)
              setWorkspace("hub")
            }}
          >
            <span
              class={`sv-status-dot ${
                localStarting()
                  ? "is-booting"
                  : activeTier() !== "local" || localOnline()
                    ? "is-live"
                    : ""
              }`}
            />
            <span>{engineChipLabel()}</span>
          </button>

          <button
            type="button"
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            aria-label={t("settings")}
            title={t("settings")}
            onClick={() => openSettings("pipeline")}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
              <circle cx="12" cy="12" r="3" />
              <path d="M19.4 15a1.65 1.65 0 0 0 .33 1.82l.06.06a2 2 0 1 1-2.83 2.83l-.06-.06a1.65 1.65 0 0 0-1.82-.33 1.65 1.65 0 0 0-1 1.51V21a2 2 0 1 1-4 0v-.09A1.65 1.65 0 0 0 9 19.4a1.65 1.65 0 0 0-1.82.33l-.06.06a2 2 0 1 1-2.83-2.83l.06-.06a1.65 1.65 0 0 0 .33-1.82 1.65 1.65 0 0 0-1.51-1H3a2 2 0 1 1 0-4h.09A1.65 1.65 0 0 0 4.6 9a1.65 1.65 0 0 0-.33-1.82l-.06-.06a2 2 0 1 1 2.83-2.83l.06.06a1.65 1.65 0 0 0 1.82.33H9a1.65 1.65 0 0 0 1-1.51V3a2 2 0 1 1 4 0v.09a1.65 1.65 0 0 0 1 1.51 1.65 1.65 0 0 0 1.82-.33l.06-.06a2 2 0 1 1 2.83 2.83l-.06.06a1.65 1.65 0 0 0-.33 1.82V9a1.65 1.65 0 0 0 1.51 1H21a2 2 0 1 1 0 4h-.09a1.65 1.65 0 0 0-1.51 1Z" />
            </svg>
            <span>{t("settings")}</span>
          </button>
        </div>
      </header>

      <main class="sv-main">
        <Show when={workspace() === "live"}>
          <LiveWorkspace
            t={t}
            activeTier={activeTier()}
            pipeSummary={pipeSummary()}
            onPipelineChanged={applyPipelineConfig}
            onOpenSettings={openSettings}
            onOpenHub={(tier) => {
              setActiveTier(tier === "cloud-api" ? "cloud-api" : "local")
              setWorkspace("hub")
            }}
            onToast={showToast}
          />
        </Show>
        <Show when={workspace() === "hub"}>
          <ComputeHubWorkspace
            t={t}
            activeTier={activeTier()}
            setActiveTier={setActiveTier}
            initialLocalTab={hubLocalTab()}
            pipeSummary={pipeSummary()}
            onPipelineChanged={applyPipelineConfig}
            onLocalStatusChanged={(st) => {
              setLocalOnline(st.online)
              setLocalStarting(st.starting)
            }}
            onOpenRuntimeSettings={() => openSettings("local")}
            onOpenFallbackSettings={() => openSettings("fallback")}
            onToast={showToast}
          />
        </Show>
      </main>

      <Show when={settingsOpen()}>
        <SettingsModal
          open={settingsOpen()}
          initialTab={settingsTab()}
          onClose={() => setSettingsOpen(false)}
          t={t}
          theme={theme()}
          setTheme={setTheme}
          mode={mode()}
          setMode={setMode}
          lang={lang()}
          setLang={setLang}
          soundOn={soundOn()}
          setSoundOn={setSoundOn}
          activeTier={activeTier()}
          setActiveTier={setActiveTier}
          onOpenHub={(tier, localTab) => {
            setActiveTier(tier === "cloud-api" ? "cloud-api" : "local")
            setHubLocalTab(localTab ?? "engines")
            setWorkspace("hub")
          }}
          onPipelineChanged={applyPipelineConfig}
          onLocalStatusChanged={(st) => {
            setLocalOnline(st.online)
            setLocalStarting(st.starting)
          }}
          onToast={showToast}
        />
      </Show>

      <Show when={wizardVisible() && !splashVisible()}>
        <FirstRunWizard
          t={t}
          pipeSummary={pipeSummary()}
          onDone={(cfg) => {
            if (cfg) applyPipelineConfig(cfg)
            setWizardVisible(false)
          }}
          onSkip={() => setWizardVisible(false)}
          onOpenLocalSettings={() => {
            try {
              localStorage.setItem("seavoice_first_run_done", "1")
            } catch {
              /* ignore */
            }
            setWizardVisible(false)
            openSettings("local")
          }}
          onToast={showToast}
        />
      </Show>

      <Show when={splashVisible()}>
        <StartupSplash
          t={t}
          steps={bootSteps()}
          error={splashError()}
          onSkip={() => setSplashVisible(false)}
          onRetry={() => void runStartupSequence()}
        />
      </Show>

      <Show when={exitOpen()}>
        <ExitConfirmModal
          t={t}
          summary={exitSummary()}
          busy={exitBusy()}
          onCancel={() => {
            if (!exitBusy()) setExitOpen(false)
          }}
          onConfirm={() => {
            setExitBusy(true)
            const resetTimer = window.setTimeout(() => {
              setExitBusy(false)
              showToast("Quit timed out — you can close the window manually or retry.")
            }, 8000)
            void quitAppCompletely().then(
              (ok) => {
                if (!ok) {
                  window.clearTimeout(resetTimer)
                  setExitBusy(false)
                  showToast("Unable to exit automatically in this preview window.")
                }
              },
              () => {
                window.clearTimeout(resetTimer)
                setExitBusy(false)
                showToast("Quit failed — please retry.")
              },
            )
          }}
        />
      </Show>

      <div class="sv-toast-region" aria-live="polite" aria-atomic="true">
        <Show when={toast()}>
          {(msg) => (
            <div class={`${glassClass("gray")} g-toast is-visible`} role="status">
              <span>{msg()}</span>
            </div>
          )}
        </Show>
      </div>
    </div>
  )
}
