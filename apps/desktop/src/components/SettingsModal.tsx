import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import {
  applyMode,
  applyTheme,
  foley,
  glassClass,
  THEME_LIST,
  type ModeId,
  type ThemeId,
} from "@seavoice/sea-glass-kit"
import type { ComputeTier } from "@seavoice/protocol"
import type { LangCode } from "../i18n/index.js"
import {
  DEFAULT_OVERLAY_PREFS,
  daemon,
  resetTauriOverlayPosition,
  setTauriOverlayClickthrough,
  setTauriOverlayGeometry,
  toggleTauriOverlay,
  type AudioDevice,
  type BenchmarkReport,
  type DiagnosticEvent,
  type McpInfoResponse,
  type McpSelfCheckReport,
  type MemorySnapshot,
  type OverlayPrefs,
  type PipelineConfig,
  type PromotionRecord,
  type RouteHealthEntry,
  type UsageSummary,
  type BudgetStatus,
  type WorkerStatus,
} from "../lib/daemon.js"
import { lockBodyScroll } from "../lib/scrollLock.js"
import { registerModalLayer } from "../lib/focusTrap.js"
import { LocalProvidersPanel } from "./LocalProvidersPanel.js"
import { AboutSection } from "./AboutSection.js"
import { formatRouteLabel } from "./providers/format.js"
import { RuntimeHardwareSection } from "./RuntimeHardwareSection.js"
import { SessionHistorySection } from "./SessionHistorySection.js"
import { SpeechModelPickerModal } from "./SpeechModelPickerModal.js"
import { GlassSelect } from "./GlassSelect.js"
import { CloudModelPickerModal } from "./providers/CloudModelPickerModal.js"
import { ProviderLogo } from "./providers/ProviderLogo.js"
import { formatUsd } from "./providers/format.js"

/** Only render daemon-generated QR SVG; reject anything with scripts,
 * event handlers, or external references (defense in depth with CSP). */
export function safeQrSvg(svg: string): string {
  const t = svg.trim()
  if (!t.startsWith("<svg") || !t.endsWith("</svg>")) return ""
  if (/<script|<foreignObject|\son\w+\s*=|href\s*=|url\(/i.test(t)) return ""
  return t
}

export type SettingsTab =
  | "pipeline"
  | "local"
  | "fallback"
  | "overlay"
  | "appearance"
  | "sessions"
  | "system"
  | "about"

interface Props {
  open: boolean
  initialTab?: SettingsTab
  onClose: () => void
  t: (k: string) => string
  theme: ThemeId
  setTheme: (th: ThemeId) => void
  mode: ModeId
  setMode: (m: ModeId) => void
  lang: LangCode
  setLang: (l: LangCode) => void
  soundOn: boolean
  setSoundOn: (v: boolean) => void
  activeTier: ComputeTier
  setActiveTier: (tier: ComputeTier) => void
  onOpenHub: (tier: ComputeTier, localTab?: "engines" | "manager") => void
  onPipelineChanged?: (cfg: PipelineConfig) => void
  onLocalStatusChanged?: (info: { online: boolean; starting: boolean; providerId: string; model: string }) => void
  onToast: (msg: string) => void
}

const ROOM_SWATCHES: Record<ThemeId, readonly [string, string, string, string]> = {
  sea: ["var(--sg-mint-a)", "var(--sg-blue-a)", "var(--sg-amber-a)", "var(--sg-coral-a)"],
  dune: ["#fde4cf", "#d6e0f2", "#e3eccb", "#fac7be"],
  mineral: ["#e4effa", "#dce6f8", "#e1f0ec", "#e8e4f6"],
}

export function SettingsModal(props: Props) {
  const [tab, setTab] = createSignal<SettingsTab>(props.initialTab ?? "pipeline")
  const [searchQuery, setSearchQuery] = createSignal("")
  let searchInputRef: HTMLInputElement | undefined
  let modalCardRef: HTMLDivElement | undefined
  const [overlayPrefs, setOverlayPrefs] = createSignal<OverlayPrefs>({ ...DEFAULT_OVERLAY_PREFS })
  const [benchBusy, setBenchBusy] = createSignal(false)
  const [benchReport, setBenchReport] = createSignal<BenchmarkReport | null>(null)
  const [memSnap, setMemSnap] = createSignal<MemorySnapshot | null>(null)
  const [speechPickerOpen, setSpeechPickerOpen] = createSignal(false)
  const [cloudPickTarget, setCloudPickTarget] = createSignal<
    "asr" | "translation" | "fallback" | "lookup" | "retranslate" | null
  >(null)
  const [connectedIds, setConnectedIds] = createSignal<Set<string>>(new Set())
  const [usageSum, setUsageSum] = createSignal<UsageSummary | null>(null)
  const [budgetInfo, setBudgetInfo] = createSignal<BudgetStatus | null>(null)
  let pipeImportRef: HTMLInputElement | undefined
  const [devices, setDevices] = createSignal<AudioDevice[]>([])
  const [selectedDevice, setSelectedDevice] = createSignal(localStorage.getItem("seavoice_audio_device") || "default")
  const [selectedMicDevice, setSelectedMicDevice] = createSignal(localStorage.getItem("seavoice_mic_device") || "default")
  const [captureMode, setCaptureMode] = createSignal<"system" | "mic" | "both">(
    ((localStorage.getItem("seavoice_capture_mode") as "system" | "mic" | "both") || "system"),
  )
  const [vadMode, setVadMode] = createSignal<"auto" | "fixed">(
    (localStorage.getItem("seavoice_vad_mode") as "auto" | "fixed") || "auto",
  )
  const [localAgreement, setLocalAgreement] = createSignal(localStorage.getItem("seavoice_la2") !== "false")
  const [autostart, setAutostart] = createSignal(false)
  const [workerStat, setWorkerStat] = createSignal<WorkerStatus | null>(null)
  const [workerBusy, setWorkerBusy] = createSignal(false)
  const [qrUrl, setQrUrl] = createSignal("http://127.0.0.1:8787/")
  const [qrSvg, setQrSvg] = createSignal("")
  const [ankiStatus, setAnkiStatus] = createSignal("")
  const [mcpInfo, setMcpInfo] = createSignal<McpInfoResponse | null>(null)
  const [mcpCheck, setMcpCheck] = createSignal<McpSelfCheckReport | null>(null)
  const [mcpCheckBusy, setMcpCheckBusy] = createSignal(false)
  const [mcpHttpBusy, setMcpHttpBusy] = createSignal(false)
  const [diagEvents, setDiagEvents] = createSignal<DiagnosticEvent[]>([])
  const [diagErrorCount, setDiagErrorCount] = createSignal(0)
  const [watchdogInfo, setWatchdogInfo] = createSignal<{
    healthy: boolean
    panic_count: number
    stall_count: number
    recovery_count: number
    unclean_exit_detected: boolean
  } | null>(null)
  const [recoverBusy, setRecoverBusy] = createSignal(false)
  const [pipeCfg, setPipeCfg] = createSignal<PipelineConfig>({
    asr_tier: "cloud-api",
    asr_provider_id: "groq",
    asr_model: "whisper-large-v3-turbo",
    asr_language: "auto",
    translation_tier: "local",
    translation_provider_id: "lmstudio",
    translation_model: "qwen2.5-7b-instruct",
    fallback_provider_id: null,
    fallback_model: null,
    target_language: "fa",
    vocabulary: "SeaVoice, Sea Glass, LM Studio, Qwen3-ASR, Parakeet, Whisper",
    glossary_pairs: [],
    worker_url: "http://127.0.0.1:8890",
    dictate_paste_on_you: false,
    prompt_preset: "anime",
    context_turns: 3,
    streaming: true,
    privacy_mode: false,
  })

  const SEARCH_INDEX = (): ReadonlyArray<{ tab: SettingsTab; title: string; keywords: string }> => [
    { tab: "pipeline", title: props.t("set_tab_pipeline"), keywords: "audio microphone mic loopback prompt preset anime movie gaming technical tone صدا میکروفون پرامپت لحن انیمه فیلم 音频 麦克风 提示词 语气" },
    { tab: "pipeline", title: props.t("mic_device_title"), keywords: "microphone mic input laptop voice capture میکروفون لپتاپ ورودی صدا 麦克风 录音" },
    { tab: "pipeline", title: props.t("pipe_sec_routing"), keywords: "stream sse context turns memory latency benchmark privacy حریم خصوصی استریم 隐私 流式" },
    { tab: "pipeline", title: props.t("dictate_vocab_title"), keywords: "audio device speaker loopback vad glossary vocabulary واژه نامه لغت 词汇 术语" },
    { tab: "local", title: props.t("rt_sec_title"), keywords: "gpu cpu vulkan runtime hardware bundled llama-server vad verify device سخت افزار کارت گرافیک ولکان 硬件 显卡" },
    { tab: "local", title: props.t("pipe_speech_model"), keywords: "asr whisper parakeet qwen3 gguf model download manager integrity repair incomplete مدل گفتار دانلود منیجر 语音 模型 下载管理" },
    { tab: "local", title: "LM Studio & llama-server", keywords: "lm studio ollama llama local gguf hy-mt3 llm connect unload محلی مدل 本地" },
    { tab: "fallback", title: props.t("set_tab_fallback"), keywords: "fallback chain promote primary failover cooldown route health جایگزین فالبک 备用 故障转移" },
    { tab: "overlay", title: props.t("set_tab_overlay"), keywords: "overlay cinema stream glass movie subtitle font opacity زیرنویس شیشه فیلم 悬浮窗 字幕" },
    { tab: "overlay", title: props.t("ov_lock"), keywords: "lock click through position reset swap order color قفل کلیک موقعیت 锁定 穿透" },
    { tab: "appearance", title: props.t("set_tab_appearance"), keywords: "theme color palette room dusk day تم رنگ پالت شب روز 主题 颜色" },
    { tab: "appearance", title: props.t("set_interface_lang"), keywords: "language farsi persian chinese english rtl زبان فارسی انگلیسی چینی 语言 中文" },
    { tab: "appearance", title: props.t("set_sound_title"), keywords: "sound foley audio click صدا کلیک صوتی 声音 音效" },
    { tab: "sessions", title: props.t("set_tab_sessions"), keywords: "history sessions delete rename export srt vtt ass speaker merge voice data prune تاریخچه جلسه گوینده ادغام خروجی 历史 会话 说话人 导出" },
    { tab: "system", title: props.t("set_tab_system"), keywords: "hotkey shortcut pause lock hide clear movie ram vram memory leak restart worker diagnostics logs obs qr anki autostart mcp claude cursor vscode agent stdio http protocol میانبر حافظه ریستارت ایجنت ام سی پی 快捷键 内存 重启 诊断 代理" },
    { tab: "about", title: props.t("set_tab_about"), keywords: "about version creator daniel danielsolo707 license github vulkan credits درباره نسخه سازنده گیت هاب 关于 版本 作者 许可" },
  ]

  const matchingSearchItems = () => {
    const q = searchQuery().trim().toLowerCase()
    if (!q) return []
    return SEARCH_INDEX().filter(
      (item) =>
        item.title.toLowerCase().includes(q) ||
        props.t(`set_tab_${item.tab}`).toLowerCase().includes(q) ||
        item.keywords.toLowerCase().includes(q),
    )
  }

  const [fbHealth, setFbHealth] = createSignal<RouteHealthEntry[]>([])
  const [fbStreak, setFbStreak] = createSignal(0)
  const [fbLastPromotion, setFbLastPromotion] = createSignal<PromotionRecord | null>(null)
  const [fbPromotionHistory, setFbPromotionHistory] = createSignal<PromotionRecord[]>([])
  const [fbUnavailable, setFbUnavailable] = createSignal<Record<string, string>>({})
  const [fbNowMs, setFbNowMs] = createSignal(Date.now())
  const unavailKey = (provider: string, model: string) => `${provider.trim().toLowerCase()}|${model.trim()}`
  const unavailableReason = (provider: string, model: string) => fbUnavailable()[unavailKey(provider, model)] ?? null
  const refreshFallbackHealth = async () => {
    const [d, cat] = await Promise.all([daemon.pipelineDiagnostics(), daemon.catalogStatus()])
    setFbNowMs(Date.now())
    if (d) {
      setFbHealth(d.route_health ?? [])
      setFbStreak(d.primary_fail_streak ?? 0)
      setFbLastPromotion(d.last_promotion ?? null)
      setFbPromotionHistory(d.promotion_history ?? [])
    }
    if (cat?.ok) {
      const next: Record<string, string> = {}
      for (const u of cat.unavailable_routes ?? []) {
        next[unavailKey(u.provider_id, u.model)] = u.reason
      }
      setFbUnavailable(next)
    }
  }
  const routeMatchKey = (provider: string, model: string, variant?: string | null) =>
    `${provider.trim().toLowerCase()}|${model.trim()}|${(variant ?? "").trim()}`
  const healthFor = (provider: string, model: string, variant?: string | null) => {
    const want = routeMatchKey(provider, model, variant)
    return fbHealth().find((h) => routeMatchKey(h.provider_id, h.model, h.variant) === want)
  }
  const syncFallbackPatch = (chain: NonNullable<PipelineConfig["fallback_chain"]>) => ({
    fallback_chain: chain,
    fallback_provider_id: chain[0]?.provider_id ?? null,
    fallback_model: chain[0]?.model ?? null,
  })
  const formatPromotionTime = (ts: number) => {
    try {
      return new Date(ts * 1000).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit", second: "2-digit" })
    } catch {
      return ""
    }
  }
  createEffect(() => {
    if (tab() !== "fallback") return
    void refreshFallbackHealth()
    const id = setInterval(() => void refreshFallbackHealth(), 4000)
    onCleanup(() => clearInterval(id))
  })

  const refreshLogs = async () => {
    const res = await daemon.diagnosticsLogs()
    if (res?.ok) {
      setDiagEvents(res.events)
      setDiagErrorCount(res.error_count)
    }
  }

  const loadAll = async () => {
    const [ov, dev, pipe, auto, qr, wStat, logs, mem, wd, provs, usg, mcp] = await Promise.all([
      daemon.overlayPrefsGet(),
      daemon.devices(),
      daemon.pipelineGet(),
      daemon.autostartGet(),
      daemon.qr(),
      daemon.workerStatus(),
      daemon.diagnosticsLogs(),
      daemon.systemMemory(),
      daemon.systemWatchdog(),
      daemon.catalogProviders({ connected: true, limit: 200 }),
      daemon.usageSummary({ range: "today" }),
      daemon.mcpInfo(),
    ])
    if (mcp?.ok) setMcpInfo(mcp)
    if (provs?.ok) {
      setConnectedIds(new Set(provs.providers.map((p) => p.id)))
    }
    if (usg?.ok) {
      setUsageSum(usg.summary)
      setBudgetInfo(usg.budget)
    }
    if (ov) setOverlayPrefs({ ...DEFAULT_OVERLAY_PREFS, ...ov })
    if (dev?.devices) setDevices(dev.devices)
    if (pipe) setPipeCfg(pipe)
    if (auto?.ok) setAutostart(Boolean(auto.enabled))
    if (qr) {
      setQrUrl(qr.url)
      setQrSvg(qr.svg)
    }
    if (wStat) setWorkerStat(wStat)
    if (logs?.ok) {
      setDiagEvents(logs.events)
      setDiagErrorCount(logs.error_count)
    }
    if (mem?.ok) setMemSnap(mem)
    if (wd?.ok) {
      setWatchdogInfo({
        healthy: wd.healthy,
        panic_count: wd.panic_count,
        stall_count: wd.stall_count,
        recovery_count: wd.recovery_count,
        unclean_exit_detected: wd.unclean_exit_detected,
      })
    }
  }

  onMount(() => {
    if (props.initialTab) setTab(props.initialTab)
    void loadAll()
    // Lock background page scroll cleanly while Settings modal is open
    onCleanup(lockBodyScroll())
    onCleanup(
      registerModalLayer(
        () => modalCardRef,
        () => {
          if (searchQuery()) setSearchQuery("")
          else props.onClose()
        },
      ),
    )

    const onKey = (e: KeyboardEvent) => {
      if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === "k") {
        e.preventDefault()
        searchInputRef?.focus()
        searchInputRef?.select()
      }
    }
    window.addEventListener("keydown", onKey)
    onCleanup(() => window.removeEventListener("keydown", onKey))
  })

  const saveOverlay = async (patch: Partial<OverlayPrefs>) => {
    const next: OverlayPrefs = { ...overlayPrefs(), ...patch }
    setOverlayPrefs(next)
    if (patch.click_through !== undefined) {
      await setTauriOverlayClickthrough(patch.click_through)
    }
    if (patch.overlay_style !== undefined) {
      await setTauriOverlayGeometry(patch.overlay_style)
    }
    await daemon.overlayPrefsSet(next)
  }

  const updatePipe = async (patch: Partial<PipelineConfig>) => {
    const prev = pipeCfg()
    const next = { ...prev, ...patch }
    setPipeCfg(next)
    const r = await daemon.pipelineSet(next)
    if (r.ok && r.data?.ok) {
      const saved = r.data.config ?? next
      setPipeCfg(saved)
      props.onPipelineChanged?.(saved)
      props.onToast(`Pipeline saved: ${saved.translation_provider_id} (${saved.translation_model})`)
    } else {
      // Roll back the optimistic update unless a newer edit has already superseded it.
      setPipeCfg((cur) => (cur === next ? prev : cur))
      const detail = (r.data as { error?: string } | null)?.error
      props.onToast(`Failed to save pipeline: ${detail || "daemon unavailable"}`)
    }
  }

  const pushPreviewCue = async () => {
    await daemon.publishCue({
      id: Date.now(),
      speaker: "them",
      lang: "EN",
      original: "The sea glass shimmers softly over the cinema frame.",
      translation: "زیرنویس شیشه‌ای SeaVoice با خوانایی کامل روی تصویر فیلم نمایش داده می‌شود.",
      partial: false,
    })
    props.onToast("Preview subtitle pushed to Movie Glass Overlay & OBS")
  }

  const copyText = async (val: string, label: string) => {
    try {
      await navigator.clipboard.writeText(val)
      props.onToast(`${label} copied`)
    } catch {
      props.onToast(`Clipboard permission denied — could not copy ${label}`)
    }
  }

  const tabs: ReadonlyArray<{ id: SettingsTab; labelKey: string; slot: "mint" | "blue" | "teal" | "amber" | "magenta" }> = [
    { id: "pipeline", labelKey: "set_tab_pipeline", slot: "mint" },
    { id: "local", labelKey: "set_tab_local", slot: "blue" },
    { id: "fallback", labelKey: "set_tab_fallback", slot: "amber" },
    { id: "overlay", labelKey: "set_tab_overlay", slot: "teal" },
    { id: "appearance", labelKey: "set_tab_appearance", slot: "mint" },
    { id: "sessions", labelKey: "set_tab_sessions", slot: "teal" },
    { id: "system", labelKey: "set_tab_system", slot: "magenta" },
    { id: "about", labelKey: "set_tab_about", slot: "blue" },
  ]

  return (
    <Portal>
    <div
      class="sv-modal-backdrop"
      role="dialog"
      aria-modal="true"
      aria-label={props.t("settings_title")}
      onClick={(e) => {
        if (e.target === e.currentTarget) props.onClose()
      }}
    >
      <div ref={modalCardRef} class={`${glassClass("white", { still: true })} sv-settings-modal`}>
        {/* Header */}
        <header class="sv-settings-head">
          <div>
            <h2 class="sv-settings-head__title">{props.t("settings_title")}</h2>
            <p class="sv-muted">{props.t("settings_sub")}</p>
          </div>
          <button
            type="button"
            class="g-dialog__close"
            aria-label={props.t("set_close")}
            onClick={props.onClose}
          >
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
              <path d="M18 6 6 18M6 6l12 12" />
            </svg>
          </button>
        </header>

        {/* Body: Sidebar + Content Pane */}
        <div class="sv-settings-body">
          <nav class="sv-settings-nav" aria-label={props.t("set_categories")}>
            <div class="sv-settings-search">
              <input
                ref={searchInputRef}
                type="search"
                class="sv-settings-search__input"
                placeholder={props.t("set_search_ph")}
                aria-label={props.t("set_search_ph")}
                value={searchQuery()}
                onInput={(e) => setSearchQuery(e.currentTarget.value)}
                onKeyDown={(e) => {
                  if (e.key === "Enter") {
                    const first = matchingSearchItems()[0]
                    if (first) {
                      setTab(first.tab)
                      setSearchQuery("")
                      foley.puckGlide()
                    }
                  }
                }}
              />
              <kbd class="sv-kbd">Ctrl+K</kbd>
            </div>

            <Show when={searchQuery().trim().length > 0 && matchingSearchItems().length === 0}>
              <div class="sv-search-results">
                <div class="sv-muted" style={{ padding: "8px 10px", "font-size": "12px" }}>
                  {props.t("set_search_empty")}
                </div>
              </div>
            </Show>
            <Show when={matchingSearchItems().length > 0}>
              <div class="sv-search-results">
                <For each={matchingSearchItems()}>
                  {(hit) => (
                    <button
                      type="button"
                      class="sv-search-hit"
                      onClick={() => {
                        setTab(hit.tab)
                        setSearchQuery("")
                        foley.puckGlide()
                      }}
                    >
                      <span>{hit.title}</span>
                      <span class="sv-muted" style={{ "font-size": "10.5px" }}>
                        {props.t(`set_tab_${hit.tab}`)}
                      </span>
                    </button>
                  )}
                </For>
              </div>
            </Show>

            <For each={tabs}>
              {(item) => {
                const active = () => tab() === item.id
                return (
                  <button
                    type="button"
                    class={`sv-settings-nav__item ${
                      active() ? `${glassClass(item.slot, { button: true, ripple: true })} is-active` : ""
                    }`}
                    aria-current={active() ? "page" : undefined}
                    onClick={() => {
                      setTab(item.id)
                      foley.puckGlide()
                    }}
                  >
                    <span>{props.t(item.labelKey)}</span>
                    <Show when={item.id === "system" && diagErrorCount() > 0}>
                      <span class="sv-nav-err-badge">{diagErrorCount()}</span>
                    </Show>
                  </button>
                )
              }}
            </For>
          </nav>

          <div class="sv-settings-pane">
            {/* TAB 1: APPEARANCE & LANGUAGE */}
            <Show when={tab() === "appearance"}>
              <div class="sv-settings-section">
                <h3 class="sv-settings-section__title">{props.t("set_theme_room")}</h3>
                <div class="sv-theme-grid" role="radiogroup" aria-label={props.t("set_theme_room")}>
                  <For each={THEME_LIST}>
                    {(item) => (
                      <button
                        type="button"
                        class="g-theme-card sv-theme-card-wide"
                        aria-pressed={props.theme === item.id}
                        onClick={(e) => {
                          props.setTheme(item.id)
                          applyTheme(item.id, { x: e.clientX, y: e.clientY })
                          void saveOverlay({ theme: item.id })
                        }}
                      >
                        <div class="g-theme-card__swatches">
                          <i style={{ "--a": item.swatchA, "--b": item.swatchB }} />
                          <i style={{ "--a": ROOM_SWATCHES[item.id][1], "--b": item.swatchB }} />
                          <i style={{ "--a": ROOM_SWATCHES[item.id][2], "--b": ROOM_SWATCHES[item.id][3] }} />
                        </div>
                        <span class="sv-theme-card__label">{props.t(`theme_${item.id}`)}</span>
                      </button>
                    )}
                  </For>
                </div>
              </div>

              <div class="sv-settings-section">
                <h3 class="sv-settings-section__title">{props.t("set_theme_mode")}</h3>
                <div class="g-seg" role="radiogroup" aria-label={props.t("set_theme_mode")}>
                  {(["day", "dusk"] as const).map((m) => (
                    <button
                      type="button"
                      role="radio"
                      aria-checked={props.mode === m}
                      class={`g-seg__item ${glassClass(props.mode === m ? (m === "dusk" ? "blue" : "amber") : "gray", {
                        button: true,
                        ripple: true,
                      })} ${props.mode === m ? "is-sel" : ""}`}
                      onClick={(e) => {
                        props.setMode(m)
                        applyMode(m, { x: e.clientX, y: e.clientY })
                        void saveOverlay({ mode: m })
                      }}
                    >
                      {m === "day" ? props.t("mode_day") : props.t("mode_dusk")}
                    </button>
                  ))}
                </div>
              </div>

              <div class="sv-settings-section">
                <h3 class="sv-settings-section__title">{props.t("set_interface_lang")}</h3>
                <div class="g-seg" role="radiogroup" aria-label={props.t("set_interface_lang")}>
                  {(
                    [
                      ["en", "English"],
                      ["fa", "فارسی"],
                      ["zh", "中文"],
                    ] as const
                  ).map(([code, label]) => (
                    <button
                      type="button"
                      role="radio"
                      aria-checked={props.lang === code}
                      class={`g-seg__item ${glassClass(props.lang === code ? "mint" : "gray", {
                        button: true,
                        ripple: true,
                      })} ${props.lang === code ? "is-sel" : ""}`}
                      onClick={() => props.setLang(code)}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              </div>

              <div class="sv-settings-row">
                <div>
                  <strong>{props.t("set_sound_title")}</strong>
                  <p class="sv-muted">{props.t("set_sound_desc")}</p>
                </div>
                <button
                  type="button"
                  role="switch"
                  aria-checked={props.soundOn}
                  aria-label={props.t("set_sound_title")}
                  class={`${glassClass("gray", { button: true })} g-switch`}
                  onClick={() => {
                    const next = !props.soundOn
                    props.setSoundOn(next)
                    foley.setEnabled(next)
                    if (next) foley.glassTap()
                  }}
                >
                  <span class="g-switch__thumb" />
                </button>
              </div>
            </Show>

            {/* TAB 2: LOCAL AI & LM STUDIO */}
            <Show when={tab() === "local"}>
              <div class="sv-settings-section">
                <div class="sv-row sv-space">
                  <div>
                    <h3 class="sv-settings-section__title">{props.t("set_compute_tier")}</h3>
                    <p class="sv-muted" style={{ "font-size": "12px", margin: "2px 0 0" }}>
                      Choose Local AI or Cloud APIs (hardware GPU/CPU is configured under Runtime below).
                    </p>
                  </div>
                  <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                    <button
                      type="button"
                      class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={() => {
                        props.onOpenHub("local", "manager")
                        props.onClose()
                      }}
                    >
                      {props.t("dm_tab_manager")}
                    </button>
                    <button
                      type="button"
                      class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={() => {
                        props.onOpenHub(props.activeTier, "engines")
                        props.onClose()
                      }}
                    >
                      {props.t("set_open_hub")}
                    </button>
                  </div>
                </div>
                <div class="g-seg" role="radiogroup" aria-label={props.t("set_compute_tier")}>
                  {(
                    [
                      ["local", props.t("tier_local"), "mint"],
                      ["cloud-api", props.t("tier_cloud_api"), "blue"],
                    ] as const
                  ).map(([id, label, slot]) => (
                    <button
                      type="button"
                      role="radio"
                      aria-checked={props.activeTier === id}
                      class={`g-seg__item ${glassClass(props.activeTier === id ? slot : "gray", {
                        button: true,
                        ripple: true,
                      })} ${props.activeTier === id ? "is-sel" : ""}`}
                      onClick={() => props.setActiveTier(id)}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              </div>

              <RuntimeHardwareSection
                t={props.t}
                onToast={props.onToast}
                pipeCfg={pipeCfg()}
                onPipelineChanged={(cfg) => {
                  setPipeCfg(cfg)
                  props.onPipelineChanged?.(cfg)
                }}
              />

              <LocalProvidersPanel
                t={props.t}
                onToast={props.onToast}
                autoBootstrap={false}
                onStateChange={(st) => {
                  props.onLocalStatusChanged?.({
                    online: st.online,
                    starting: st.starting,
                    providerId: st.providerId,
                    model: st.model,
                  })
                  if (st.config) {
                    setPipeCfg(st.config)
                    props.onPipelineChanged?.(st.config)
                  }
                }}
              />
            </Show>

            {/* TAB 3: MOVIE GLASS OVERLAY */}
            <Show when={tab() === "overlay"}>
              <div class="sv-row">
                <button
                  type="button"
                  class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={async () => {
                    try {
                      const ok = await toggleTauriOverlay()
                      props.onToast(ok ? "Movie Glass Overlay toggled" : "Failed to toggle overlay window")
                    } catch {
                      props.onToast("Failed to toggle overlay window")
                    }
                  }}
                >
                  {props.t("btn_movie_overlay")}
                </button>
                <button
                  type="button"
                  class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => void pushPreviewCue()}
                >
                  {props.t("ov_preview_btn")}
                </button>
              </div>

              <div class="sv-settings-section">
                <h3 class="sv-settings-section__title">{props.t("ov_style_title")}</h3>
                <div class="g-seg" role="radiogroup" aria-label={props.t("ov_style_title")}>
                  {(
                    [
                      ["cinema", props.t("ov_style_cinema")],
                      ["stream", props.t("ov_style_stream")],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      type="button"
                      role="radio"
                      aria-checked={overlayPrefs().overlay_style === id}
                      class={`g-seg__item ${glassClass(overlayPrefs().overlay_style === id ? "teal" : "gray", {
                        button: true,
                        ripple: true,
                      })} ${overlayPrefs().overlay_style === id ? "is-sel" : ""}`}
                      onClick={() => void saveOverlay({ overlay_style: id })}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              </div>

              <div class="sv-settings-section">
                <h3 class="sv-settings-section__title">{props.t("ov_lines_title")}</h3>
                <div class="g-seg" role="radiogroup" aria-label={props.t("ov_lines_title")}>
                  {(
                    [
                      ["both", props.t("ov_lines_both")],
                      ["translation", props.t("ov_lines_trans")],
                      ["original", props.t("ov_lines_orig")],
                    ] as const
                  ).map(([id, label]) => (
                    <button
                      type="button"
                      role="radio"
                      aria-checked={overlayPrefs().display_lines === id}
                      class={`g-seg__item ${glassClass(overlayPrefs().display_lines === id ? "mint" : "gray", {
                        button: true,
                        ripple: true,
                      })} ${overlayPrefs().display_lines === id ? "is-sel" : ""}`}
                      onClick={() => void saveOverlay({ display_lines: id })}
                    >
                      {label}
                    </button>
                  ))}
                </div>
              </div>

              <div class="sv-row">
                <div class="sv-field">
                  <label for="ov-fs">
                    {props.t("ov_font_size")} ({overlayPrefs().font_size}px)
                  </label>
                  <input
                    id="ov-fs"
                    type="range"
                    min={13}
                    max={36}
                    step={1}
                    value={overlayPrefs().font_size}
                    onInput={(e) => {
                      const nextSize = Number(e.currentTarget.value)
                      void saveOverlay({ font_size: nextSize, original_font_size: null, translation_font_size: null })
                    }}
                  />
                </div>
                <div class="sv-field">
                  <label for="ov-tint">
                    {props.t("ov_glass_tint")} ({Math.round(overlayPrefs().glass_tint * 100)}%)
                  </label>
                  <input
                    id="ov-tint"
                    type="range"
                    min={0}
                    max={95}
                    step={5}
                    value={Math.round(overlayPrefs().glass_tint * 100)}
                    onInput={(e) => void saveOverlay({ glass_tint: Number(e.currentTarget.value) / 100 })}
                  />
                </div>
                <div class="sv-field">
                  <label for="ov-op">
                    {props.t("ov_opacity")} ({Math.round(overlayPrefs().opacity * 100)}%)
                  </label>
                  <input
                    id="ov-op"
                    type="range"
                    min={40}
                    max={100}
                    step={2}
                    value={Math.round(overlayPrefs().opacity * 100)}
                    onInput={(e) => void saveOverlay({ opacity: Number(e.currentTarget.value) / 100 })}
                  />
                </div>
              </div>

              <div class="sv-row">
                <div class="sv-field">
                  <label for="ov-autohide">{props.t("ov_auto_hide")}</label>
                  <GlassSelect
                    id="ov-autohide"
                    ariaLabel={props.t("ov_auto_hide")}
                    size="md"
                    value={String(overlayPrefs().auto_hide_sec)}
                    options={[
                      { value: "0", label: props.t("ov_auto_hide_off") },
                      { value: "3", label: "3s" },
                      { value: "6", label: "6s" },
                      { value: "10", label: "10s" },
                      { value: "15", label: "15s" },
                    ]}
                    onChange={(v) => void saveOverlay({ auto_hide_sec: Number(v) })}
                  />
                </div>
                <div class="sv-field">
                  <label for="ov-layout">{props.t("ov_layout_title")}</label>
                  <GlassSelect
                    id="ov-layout"
                    ariaLabel={props.t("ov_layout_title")}
                    size="md"
                    value={overlayPrefs().layout_mode}
                    options={[
                      { value: "rollup", label: props.t("ov_layout_rollup") },
                      { value: "wrap", label: props.t("ov_layout_wrap") },
                      { value: "shrink", label: props.t("ov_layout_shrink") },
                      { value: "ellipsis", label: props.t("ov_layout_ellipsis") },
                    ]}
                    onChange={(v) =>
                      void saveOverlay({
                        layout_mode: v as OverlayPrefs["layout_mode"],
                      })
                    }
                  />
                </div>
              </div>

              <div class="sv-group-card">
                <div class="sv-list-row">
                  <div class="sv-list-row__main">
                    <strong>{props.t("ov_outline_title")}</strong>
                    <span class="sv-muted">{props.t("ov_outline_desc")}</span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-label={props.t("ov_outline_title")}
                    aria-checked={overlayPrefs().text_outline}
                    class={`${glassClass("gray", { button: true })} g-switch`}
                    onClick={() => void saveOverlay({ text_outline: !overlayPrefs().text_outline })}
                  >
                    <span class="g-switch__thumb" />
                  </button>
                </div>

                <div class="sv-list-row">
                  <div class="sv-list-row__main">
                    <strong>{props.t("ov_ct_title")}</strong>
                    <span class="sv-muted">{props.t("ov_ct_desc")}</span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-label={props.t("ov_ct_title")}
                    aria-checked={overlayPrefs().click_through}
                    class={`${glassClass("gray", { button: true })} g-switch g-switch--blue`}
                    onClick={() => void saveOverlay({ click_through: !overlayPrefs().click_through })}
                  >
                    <span class="g-switch__thumb" />
                  </button>
                </div>

                <div class="sv-list-row">
                  <div class="sv-list-row__main">
                    <strong>{props.t("ov_swap_title")}</strong>
                    <span class="sv-muted">{props.t("ov_swap_desc")}</span>
                  </div>
                  <button
                    type="button"
                    role="switch"
                    aria-label={props.t("ov_swap_title")}
                    aria-checked={Boolean(overlayPrefs().swap_order)}
                    class={`${glassClass("gray", { button: true })} g-switch`}
                    onClick={() => void saveOverlay({ swap_order: !overlayPrefs().swap_order })}
                  >
                    <span class="g-switch__thumb" />
                  </button>
                </div>
              </div>

              <div class="sv-row">
                <div class="sv-field" style={{ "min-width": "135px" }}>
                  <label for="ov-orig-color" style={{ "white-space": "nowrap" }}>{props.t("ov_orig_color")}</label>
                  <div class="sv-row" style={{ gap: "6px", "flex-wrap": "nowrap" }}>
                    <input
                      id="ov-orig-color"
                      type="color"
                      class="sv-color-input"
                      value={overlayPrefs().original_color || (props.mode === "day" ? "#3a3833" : "#e2e8f0")}
                      onInput={(e) => void saveOverlay({ original_color: e.currentTarget.value })}
                    />
                    <span class="sv-muted sv-mono" style={{ "white-space": "nowrap" }}>{overlayPrefs().original_color || props.t("ov_color_default")}</span>
                  </div>
                </div>
                <div class="sv-field" style={{ "min-width": "135px" }}>
                  <label for="ov-tr-color" style={{ "white-space": "nowrap" }}>{props.t("ov_tr_color")}</label>
                  <div class="sv-row" style={{ gap: "6px", "flex-wrap": "nowrap" }}>
                    <input
                      id="ov-tr-color"
                      type="color"
                      class="sv-color-input"
                      value={overlayPrefs().translation_color || (props.mode === "day" ? "#0d5957" : "#fefce8")}
                      onInput={(e) => void saveOverlay({ translation_color: e.currentTarget.value })}
                    />
                    <span class="sv-muted sv-mono" style={{ "white-space": "nowrap" }}>{overlayPrefs().translation_color || props.t("ov_color_default")}</span>
                  </div>
                </div>
                <div class="sv-row" style={{ "align-self": "flex-end", gap: "6px" }}>
                  <button
                    type="button"
                    class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() =>
                      void saveOverlay({
                        original_color: "",
                        translation_color: "",
                        original_bg: "",
                        translation_bg: "",
                        original_font_size: null,
                        translation_font_size: null,
                        original_opacity: null,
                        translation_opacity: null,
                      })
                    }
                  >
                    {props.t("ov_reset_colors")}
                  </button>
                  <button
                    type="button"
                    class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={async () => {
                      await resetTauriOverlayPosition()
                      props.onToast("Overlay snapped back to default position")
                    }}
                  >
                    {props.t("ov_reset_pos")}
                  </button>
                </div>
              </div>

              <div class="sv-ov-sliders-grid">
                <div class="sv-field">
                  <label for="ov-orig-size">{props.t("ov_orig_size")} ({overlayPrefs().original_font_size ?? Math.max(12, overlayPrefs().font_size - 5)}px)</label>
                  <input
                    id="ov-orig-size"
                    type="range"
                    min="10"
                    max="44"
                    value={overlayPrefs().original_font_size ?? Math.max(12, overlayPrefs().font_size - 5)}
                    onInput={(e) => void saveOverlay({ original_font_size: Number(e.currentTarget.value) })}
                  />
                </div>
                <div class="sv-field">
                  <label for="ov-orig-op">{props.t("ov_orig_opacity")} ({Math.round((overlayPrefs().original_opacity ?? 0.82) * 100)}%)</label>
                  <input
                    id="ov-orig-op"
                    type="range"
                    min="0.15"
                    max="1"
                    step="0.05"
                    value={overlayPrefs().original_opacity ?? 0.82}
                    onInput={(e) => void saveOverlay({ original_opacity: Number(e.currentTarget.value) })}
                  />
                </div>
                <div class="sv-field">
                  <label for="ov-tr-size">{props.t("ov_tr_size")} ({overlayPrefs().translation_font_size ?? overlayPrefs().font_size}px)</label>
                  <input
                    id="ov-tr-size"
                    type="range"
                    min="12"
                    max="56"
                    value={overlayPrefs().translation_font_size ?? overlayPrefs().font_size}
                    onInput={(e) => void saveOverlay({ translation_font_size: Number(e.currentTarget.value) })}
                  />
                </div>
                <div class="sv-field">
                  <label for="ov-tr-op">{props.t("ov_tr_opacity")} ({Math.round((overlayPrefs().translation_opacity ?? 1) * 100)}%)</label>
                  <input
                    id="ov-tr-op"
                    type="range"
                    min="0.15"
                    max="1"
                    step="0.05"
                    value={overlayPrefs().translation_opacity ?? 1}
                    onInput={(e) => void saveOverlay({ translation_opacity: Number(e.currentTarget.value) })}
                  />
                </div>
              </div>
            </Show>

            {/* TAB 4: AUDIO & TRANSLATION PIPELINE (CLEAN HEX-STYLE GROUPED CARDS) */}
            <Show when={tab() === "pipeline"}>
              {/* Group 1: Audio & Active Engines */}
              <div class="sv-hex-section">
                <span class="sv-hex-label">{props.t("pipe_sec_audio")}</span>
                <div class="sv-group-card">
                  <div class="sv-list-row" style={{ "flex-wrap": "wrap", gap: "8px" }}>
                    <div class="sv-list-row__main">
                      <strong>{props.t("mic_mode_title")}</strong>
                      <span class="sv-muted">{props.t("mic_mode_desc")}</span>
                    </div>
                    <div class="g-seg" role="radiogroup" aria-label={props.t("mic_mode_title")}>
                      {(
                        [
                          ["system", props.t("mic_mode_system"), "teal"],
                          ["mic", props.t("mic_mode_mic"), "mint"],
                          ["both", props.t("mic_mode_both"), "blue"],
                        ] as const
                      ).map(([id, label, slot]) => (
                        <button
                          type="button"
                          role="radio"
                          aria-checked={captureMode() === id}
                          class={`g-seg__item ${glassClass(captureMode() === id ? slot : "gray", { button: true, ripple: true })} ${captureMode() === id ? "is-sel" : ""}`}
                          onClick={() => {
                            setCaptureMode(id)
                            localStorage.setItem("seavoice_capture_mode", id)
                            window.dispatchEvent(new CustomEvent("seavoice-capture-mode-changed", { detail: id }))
                          }}
                        >
                          {label}
                        </button>
                      ))}
                    </div>
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("live_device")}</strong>
                      <span class="sv-muted">{props.t("pipe_dev_desc")}</span>
                    </div>
                    <GlassSelect
                      id="set-dev"
                      ariaLabel={props.t("live_device")}
                      size="sm"
                      maxWidth="250px"
                      minMenuWidth={250}
                      leadingIcon="audio"
                      align="end"
                      value={selectedDevice()}
                      options={[
                        { value: "default", label: props.t("pipe_dev_default"), dot: "ready" },
                        ...devices()
                          .filter((d) => d.kind === "loopback")
                          .map((d) => ({
                            value: d.name,
                            label: d.name,
                            hint: d.is_default ? props.t("ov_color_default") : undefined,
                            dot: (d.is_default ? "live" : "idle") as "live" | "idle",
                          })),
                      ]}
                      onChange={(v) => {
                        setSelectedDevice(v)
                        localStorage.setItem("seavoice_audio_device", v)
                      }}
                    />
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("mic_device_title")}</strong>
                      <span class="sv-muted">{props.t("mic_device_desc")}</span>
                    </div>
                    <GlassSelect
                      id="set-mic-dev"
                      ariaLabel={props.t("mic_device_title")}
                      size="sm"
                      maxWidth="250px"
                      minMenuWidth={250}
                      leadingIcon="audio"
                      align="end"
                      value={selectedMicDevice()}
                      options={[
                        { value: "default", label: props.t("mic_dev_default"), dot: "ready" },
                        ...devices()
                          .filter((d) => d.kind === "mic")
                          .map((d) => ({
                            value: d.name,
                            label: d.name,
                            hint: d.is_default ? props.t("ov_color_default") : undefined,
                            dot: (d.is_default ? "live" : "idle") as "live" | "idle",
                          })),
                      ]}
                      onChange={(v) => {
                        setSelectedMicDevice(v)
                        localStorage.setItem("seavoice_mic_device", v)
                      }}
                    />
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("live_asr_backend")}</strong>
                      <span class="sv-muted">{props.t("pipe_asr_desc")}</span>
                    </div>
                    <div class="sv-row" style={{ gap: "6px" }}>
                      <GlassSelect
                        id="set-asr"
                        ariaLabel={props.t("live_asr_backend")}
                        size="sm"
                        minMenuWidth={220}
                        align="end"
                        value={pipeCfg().asr_tier === "local" ? "local" : "cloud-api"}
                        options={[
                          { value: "local", label: props.t("pipe_asr_local") },
                          { value: "cloud-api", label: `Cloud API (${pipeCfg().asr_provider_id})` },
                        ]}
                        onChange={(tier) => {
                          if (tier === "local") {
                            void updatePipe({ asr_tier: "local", asr_provider_id: "transcribe-cpp", asr_model: pipeCfg().asr_model || "qwen3_asr06_b" })
                          } else {
                            setCloudPickTarget("asr")
                          }
                        }}
                      />
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => setCloudPickTarget("asr")}
                      >
                        {props.t("hub_browse_models")}
                      </button>
                    </div>
                  </div>

                  <div class="sv-list-row sv-list-row--interactive" onClick={() => setSpeechPickerOpen(true)}>
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_speech_model")}</strong>
                      <span class="sv-muted">{props.t("pipe_speech_model_desc")}</span>
                    </div>
                    <button
                      type="button"
                      class="sv-row-picker-trigger"
                      onClick={(e) => {
                        e.stopPropagation()
                        setSpeechPickerOpen(true)
                      }}
                    >
                      <span class="sv-mono" dir="ltr">{pipeCfg().asr_model || "qwen3_asr06_b"}</span>
                      <span class="sv-chevron">›</span>
                    </button>
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("live_translator")}</strong>
                      <span class="sv-muted">{props.t("pipe_mt_desc")}</span>
                    </div>
                    <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                      <button
                        type="button"
                        class="sv-row-picker-trigger"
                        onClick={() => setCloudPickTarget("translation")}
                      >
                        <ProviderLogo id={pipeCfg().translation_provider_id} size={15} />
                        <span class="sv-mono" dir="ltr">
                          {pipeCfg().translation_provider_id}/{pipeCfg().translation_model}
                          {pipeCfg().translation_variant ? `#${pipeCfg().translation_variant}` : ""}
                        </span>
                        <span class="sv-chevron">›</span>
                      </button>
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => {
                          props.onOpenHub("local")
                          props.onClose()
                        }}
                      >
                        {props.t("tier_local")}
                      </button>
                    </div>
                  </div>
                </div>
              </div>

              {/* Group 1.5: Routing, Fallback Chain, Variant Policy, Budgets & Usage */}
              <div class="sv-hex-section">
                <span class="sv-hex-label">{props.t("pipe_sec_routing")}</span>
                <div class="sv-group-card">
                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_variant_policy")}</strong>
                      <span class="sv-muted">{props.t("pipe_variant_policy_desc")}</span>
                    </div>
                    <GlassSelect
                      id="set-vpolicy"
                      ariaLabel={props.t("pipe_variant_policy")}
                      size="sm"
                      minMenuWidth={180}
                      align="end"
                      value={pipeCfg().live_variant_policy || "fastest"}
                      options={[
                        { value: "fastest", label: "Fastest (min TTFT)" },
                        { value: "balanced", label: "Balanced" },
                        { value: "quality", label: "Quality (max reasoning)" },
                        { value: "explicit", label: "Use Model #variant" },
                      ]}
                      onChange={(v) => void updatePipe({ live_variant_policy: v })}
                    />
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_fallback_chain")}</strong>
                      <span class="sv-muted">
                        {(pipeCfg().fallback_chain ?? []).length > 0
                          ? `${pipeCfg().fallback_chain!.length} · ${formatRouteLabel(pipeCfg().fallback_chain![0].provider_id, pipeCfg().fallback_chain![0].model)}`
                          : props.t("pipe_fallback_empty")}
                      </span>
                    </div>
                    <button
                      type="button"
                      class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={() => setTab("fallback")}
                    >
                      {props.t("fb_view_chain")}
                    </button>
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_lookup_override")}</strong>
                      <span class="sv-muted">{pipeCfg().lookup_ref || props.t("pipe_uses_primary")}</span>
                    </div>
                    <div class="sv-row" style={{ gap: "6px" }}>
                      <button type="button" class="sv-link-btn" onClick={() => setCloudPickTarget("lookup")}>
                        {props.t("hub_change")}
                      </button>
                      <Show when={pipeCfg().lookup_ref}>
                        <button type="button" class="sv-link-btn" onClick={() => void updatePipe({ lookup_ref: null })}>
                          ×
                        </button>
                      </Show>
                    </div>
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_retranslate_override")}</strong>
                      <span class="sv-muted">{pipeCfg().retranslate_ref || props.t("pipe_uses_primary")}</span>
                    </div>
                    <div class="sv-row" style={{ gap: "6px" }}>
                      <button type="button" class="sv-link-btn" onClick={() => setCloudPickTarget("retranslate")}>
                        {props.t("hub_change")}
                      </button>
                      <Show when={pipeCfg().retranslate_ref}>
                        <button type="button" class="sv-link-btn" onClick={() => void updatePipe({ retranslate_ref: null })}>
                          ×
                        </button>
                      </Show>
                    </div>
                  </div>

                  <div class="sv-list-row" style={{ "flex-wrap": "wrap", gap: "8px" }}>
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_budget_title")}</strong>
                      <span class="sv-muted">{props.t("pipe_budget_desc")}</span>
                    </div>
                    <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                      <input
                        type="number"
                        min={0}
                        step={0.1}
                        class="sv-input sv-input--compact sv-mono"
                        style={{ width: "108px" }}
                        placeholder="Sess $"
                        value={pipeCfg().budget_session_usd ?? ""}
                        onChange={(e) => {
                          const n = Number(e.currentTarget.value)
                          void updatePipe({ budget_session_usd: e.currentTarget.value && n > 0 ? n : null })
                        }}
                      />
                      <input
                        type="number"
                        min={0}
                        step={0.5}
                        class="sv-input sv-input--compact sv-mono"
                        style={{ width: "108px" }}
                        placeholder="Day $"
                        value={pipeCfg().budget_daily_usd ?? ""}
                        onChange={(e) => {
                          const n = Number(e.currentTarget.value)
                          void updatePipe({ budget_daily_usd: e.currentTarget.value && n > 0 ? n : null })
                        }}
                      />
                      <GlassSelect
                        id="set-budget-act"
                        ariaLabel={props.t("pipe_budget_title")}
                        size="sm"
                        align="end"
                        value={pipeCfg().budget_action || "warn"}
                        options={[
                          { value: "warn", label: "Warn only" },
                          { value: "fallback-local", label: "Fallback Local" },
                          { value: "pause-cloud", label: "Pause Cloud" },
                        ]}
                        onChange={(v) => void updatePipe({ budget_action: v })}
                      />
                    </div>
                  </div>

                  <div class="sv-list-row" style={{ "flex-wrap": "wrap", gap: "8px" }}>
                    <div class="sv-list-row__main">
                      <Show
                        when={usageSum()}
                        fallback={
                          <span class="sv-muted" style={{ "font-size": "12px" }}>
                            {props.t("hub_today_cost")}: —
                          </span>
                        }
                      >
                        {(u) => (
                          <>
                            <div class="sv-row" style={{ gap: "6px" }}>
                              <strong>{props.t("hub_today_cost")}: {formatUsd(u().cost_usd)}</strong>
                              <Show when={budgetInfo()?.warning}><span class="sv-mini-tag is-amber">80%+</span></Show>
                              <Show when={budgetInfo()?.exceeded}><span class="sv-mini-tag is-coral">CAPPED</span></Show>
                            </div>
                            <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                              {u().requests} req · {(u().input_tokens + u().output_tokens).toLocaleString()} tok · avg {Math.round(u().avg_latency_ms)}ms
                            </span>
                          </>
                        )}
                      </Show>
                    </div>
                    <div class="sv-row" style={{ gap: "6px" }}>
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={async () => {
                          const cfg = await daemon.providersExport()
                          if (!cfg) {
                            props.onToast("Daemon offline — export failed")
                            return
                          }
                          const blob = new Blob([JSON.stringify(cfg, null, 2)], { type: "application/json" })
                          const url = URL.createObjectURL(blob)
                          const a = document.createElement("a")
                          a.href = url
                          a.download = `seavoice-providers-${new Date().toISOString().slice(0, 10)}.json`
                          a.click()
                          URL.revokeObjectURL(url)
                          props.onToast("Exported sanitized config (zero secrets)")
                        }}
                      >
                        {props.t("hub_export_cfg")}
                      </button>
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => pipeImportRef?.click()}
                      >
                        {props.t("hub_import_cfg")}
                      </button>
                      <input
                        ref={pipeImportRef}
                        type="file"
                        accept="application/json"
                        style={{ display: "none" }}
                        onChange={async (e) => {
                          const f = e.currentTarget.files?.[0]
                          if (!f) return
                          try {
                            const r = await daemon.providersImport(JSON.parse(await f.text()) as Record<string, unknown>)
                            props.onToast(r.ok ? `Imported ${r.data?.imported_custom_providers ?? 0} custom providers` : `Import failed: ${r.data?.error ?? ""}`)
                          } catch {
                            props.onToast("Invalid JSON file")
                          }
                          e.currentTarget.value = ""
                        }}
                      />
                    </div>
                  </div>
                </div>
              </div>

              {/* Group 2: Subtitle Tone, Context & Real-Time Controls */}
              <div class="sv-hex-section">
                <span class="sv-hex-label">{props.t("pipe_sec_quality")}</span>
                <div class="sv-group-card">
                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_preset_title")}</strong>
                      <span class="sv-muted">{props.t("pipe_preset_desc")}</span>
                    </div>
                    <GlassSelect
                      id="set-preset"
                      ariaLabel={props.t("pipe_preset_title")}
                      size="sm"
                      minMenuWidth={210}
                      align="end"
                      leadingIcon="tone"
                      value={pipeCfg().prompt_preset || "anime"}
                      options={[
                        { value: "anime", label: props.t("pipe_preset_anime") },
                        { value: "daily", label: props.t("pipe_preset_daily") },
                        { value: "esports", label: props.t("pipe_preset_esports") },
                        { value: "technical", label: props.t("pipe_preset_technical") },
                        { value: "custom", label: props.t("pipe_preset_custom") },
                      ]}
                      onChange={(v) => void updatePipe({ prompt_preset: v })}
                    />
                  </div>

                  <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "8px" }}>
                    <div class="sv-row sv-space">
                      <div>
                        <strong>{props.t("pipe_custom_title")}</strong>
                        <p class="sv-muted">
                          {pipeCfg().prompt_preset === "custom"
                            ? props.t("pipe_custom_desc_replace")
                            : props.t("pipe_custom_desc_extra")}
                        </p>
                      </div>
                      <button
                        type="button"
                        class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => void updatePipe({ custom_prompt: pipeCfg().custom_prompt || "" })}
                      >
                        {props.t("pipe_save_prompt")}
                      </button>
                    </div>
                    <textarea
                      class="sv-input"
                      rows={2}
                      placeholder={props.t("pipe_custom_ph")}
                      value={pipeCfg().custom_prompt || ""}
                      onInput={(e) => setPipeCfg({ ...pipeCfg(), custom_prompt: e.currentTarget.value })}
                    />
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_ctx_title")} ({pipeCfg().context_turns ?? 3} {props.t("pipe_ctx_turns")})</strong>
                      <span class="sv-muted">{props.t("pipe_ctx_desc")}</span>
                    </div>
                    <input
                      id="set-ctx"
                      type="range"
                      min={0}
                      max={12}
                      step={1}
                      style={{ width: "130px" }}
                      value={pipeCfg().context_turns ?? 3}
                      onInput={(e) => void updatePipe({ context_turns: Number(e.currentTarget.value) })}
                    />
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_stream_title")}</strong>
                      <span class="sv-muted">{props.t("pipe_stream_desc")}</span>
                    </div>
                    <button
                      type="button"
                      role="switch"
                      aria-label={props.t("pipe_stream_title")}
                      aria-checked={pipeCfg().streaming !== false}
                      class={`${glassClass("gray", { button: true })} g-switch`}
                      onClick={() => void updatePipe({ streaming: !(pipeCfg().streaming !== false) })}
                    >
                      <span class="g-switch__thumb" />
                    </button>
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_la2_title")}</strong>
                      <span class="sv-muted">{props.t("pipe_la2_desc")}</span>
                    </div>
                    <button
                      type="button"
                      role="switch"
                      aria-label={props.t("pipe_la2_title")}
                      aria-checked={localAgreement()}
                      class={`${glassClass("gray", { button: true })} g-switch`}
                      onClick={() => {
                        const next = !localAgreement()
                        setLocalAgreement(next)
                        localStorage.setItem("seavoice_la2", String(next))
                      }}
                    >
                      <span class="g-switch__thumb" />
                    </button>
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_vad_title")}</strong>
                      <span class="sv-muted">{props.t("pipe_vad_desc")}</span>
                    </div>
                    <button
                      type="button"
                      role="switch"
                      aria-label={props.t("pipe_vad_title")}
                      aria-checked={vadMode() === "auto"}
                      class={`${glassClass("gray", { button: true })} g-switch g-switch--blue`}
                      onClick={() => {
                        const next = vadMode() === "auto" ? "fixed" : "auto"
                        setVadMode(next)
                        localStorage.setItem("seavoice_vad_mode", next)
                      }}
                    >
                      <span class="g-switch__thumb" />
                    </button>
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_privacy_title")}</strong>
                      <span class="sv-muted">{props.t("pipe_privacy_desc")}</span>
                    </div>
                    <button
                      type="button"
                      role="switch"
                      aria-label={props.t("pipe_privacy_title")}
                      aria-checked={Boolean(pipeCfg().privacy_mode)}
                      class={`${glassClass("gray", { button: true })} g-switch g-switch--amber`}
                      onClick={() => void updatePipe({ privacy_mode: !pipeCfg().privacy_mode })}
                    >
                      <span class="g-switch__thumb" />
                    </button>
                  </div>
                </div>
              </div>

              {/* Group 3: Benchmark & Vocabulary */}
              <div class="sv-hex-section">
                <span class="sv-hex-label">{props.t("pipe_sec_bench")}</span>
                <div class="sv-group-card">
                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("pipe_bench_title")}</strong>
                      <span class="sv-muted">{props.t("pipe_bench_desc")}</span>
                    </div>
                    <button
                      type="button"
                      disabled={benchBusy()}
                      class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={async () => {
                        setBenchBusy(true)
                        try {
                          const r = await daemon.translateBenchmark(pipeCfg().target_language)
                          if (r.ok && r.data) {
                            setBenchReport(r.data)
                            props.onToast(`Benchmark: ${r.data.passed}/${r.data.total} passed · avg ${r.data.avg_ms}ms`)
                          }
                        } finally {
                          setBenchBusy(false)
                        }
                      }}
                    >
                      {benchBusy() ? props.t("pipe_bench_busy") : props.t("pipe_bench_run")}
                    </button>
                  </div>

                  <Show when={benchReport()}>
                    {(rep) => (
                      <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch" }}>
                        <div class="sv-muted sv-mono">
                          {rep().provider_id} · {rep().model} → {rep().target_lang.toUpperCase()} · Avg: {rep().avg_ms}ms ({rep().passed}/{rep().total})
                        </div>
                        <div class="sv-diag-list" style={{ "max-height": "150px" }}>
                          <For each={rep().results}>
                            {(row) => (
                              <div class={`sv-diag-item ${row.ok ? "" : "is-error"}`}>
                                <div class="sv-row sv-space">
                                  <span class="sv-mono" style={{ "font-size": "11px" }}>
                                    [{row.source.toUpperCase()}] {row.original}
                                  </span>
                                  <span class="sv-mono" style={{ "font-size": "11px" }}>
                                    {row.ms}ms
                                  </span>
                                </div>
                                <div class="sv-bidi" dir="auto" style={{ "font-size": "12px", "font-weight": "600" }}>
                                  {row.ok ? row.translation : row.error}
                                </div>
                              </div>
                            )}
                          </For>
                        </div>
                      </div>
                    )}
                  </Show>

                  <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "8px" }}>
                    <div class="sv-row sv-space">
                      <strong>{props.t("dictate_vocab_title")}</strong>
                      <button
                        type="button"
                        class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => void updatePipe({ vocabulary: pipeCfg().vocabulary })}
                      >
                        {props.t("dictate_save_vocab")}
                      </button>
                    </div>
                    <textarea
                      class="sv-input"
                      rows={2}
                      value={pipeCfg().vocabulary}
                      onInput={(e) => setPipeCfg({ ...pipeCfg(), vocabulary: e.currentTarget.value })}
                    />
                  </div>

                  <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "8px" }}>
                    <div class="sv-row sv-space">
                      <div>
                        <strong>{props.t("glossary_title")}</strong>
                        <p class="sv-muted">{props.t("glossary_desc")}</p>
                      </div>
                      <div class="sv-row" style={{ gap: "6px" }}>
                        <button
                          type="button"
                          class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() =>
                            setPipeCfg({
                              ...pipeCfg(),
                              glossary_pairs: [...(pipeCfg().glossary_pairs ?? []), { source: "", target: "" }],
                            })
                          }
                        >
                          {props.t("glossary_add")}
                        </button>
                        <button
                          type="button"
                          class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() =>
                            void updatePipe({
                              glossary_pairs: (pipeCfg().glossary_pairs ?? [])
                                .map((pair) => ({
                                  source: pair.source.replace(/\s+/g, " ").trim().slice(0, 120),
                                  target: pair.target.replace(/\s+/g, " ").trim().slice(0, 120),
                                }))
                                .filter((pair) => pair.source && pair.target)
                                .slice(0, 100),
                            })
                          }
                        >
                          {props.t("glossary_save")}
                        </button>
                      </div>
                    </div>
                    <Show
                      when={(pipeCfg().glossary_pairs ?? []).length > 0}
                      fallback={<p class="sv-muted">{props.t("glossary_empty")}</p>}
                    >
                      <For each={pipeCfg().glossary_pairs ?? []}>
                        {(pair, index) => (
                          <div class="sv-row" style={{ gap: "6px", "align-items": "center" }}>
                            <input
                              class="sv-input sv-input--compact"
                              style={{ flex: "1", "min-width": "0" }}
                              aria-label={props.t("glossary_source")}
                              placeholder={props.t("glossary_source_ph")}
                              value={pair.source}
                              maxLength={120}
                              onInput={(e) => {
                                const pairs = [...(pipeCfg().glossary_pairs ?? [])]
                                pairs[index()] = { ...pairs[index()], source: e.currentTarget.value }
                                setPipeCfg({ ...pipeCfg(), glossary_pairs: pairs })
                              }}
                            />
                            <span aria-hidden="true">→</span>
                            <input
                              class="sv-input sv-input--compact"
                              style={{ flex: "1", "min-width": "0" }}
                              aria-label={props.t("glossary_target")}
                              placeholder={props.t("glossary_target_ph")}
                              value={pair.target}
                              maxLength={120}
                              onInput={(e) => {
                                const pairs = [...(pipeCfg().glossary_pairs ?? [])]
                                pairs[index()] = { ...pairs[index()], target: e.currentTarget.value }
                                setPipeCfg({ ...pipeCfg(), glossary_pairs: pairs })
                              }}
                            />
                            <button
                              type="button"
                              class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                              aria-label={props.t("glossary_remove")}
                              title={props.t("glossary_remove")}
                              onClick={() =>
                                setPipeCfg({
                                  ...pipeCfg(),
                                  glossary_pairs: (pipeCfg().glossary_pairs ?? []).filter(
                                    (_, i) => i !== index(),
                                  ),
                                })
                              }
                            >
                              ×
                            </button>
                          </div>
                        )}
                      </For>
                    </Show>
                  </div>
                </div>
              </div>

              <Show when={speechPickerOpen()}>
                <SpeechModelPickerModal
                  t={props.t}
                  open={speechPickerOpen()}
                  initialLang={pipeCfg().asr_language || "auto"}
                  loadedModels={workerStat()?.health?.loaded_models ?? []}
                  activeModelId={pipeCfg().asr_model || "qwen3_asr06_b"}
                  onClose={() => setSpeechPickerOpen(false)}
                  onChanged={() => void loadAll()}
                  onToast={props.onToast}
                />
              </Show>

            </Show>

            {/* TAB: FALLBACK MODELS (primary + ordered chain + route health) */}
            <Show when={tab() === "fallback"}>
              <div class="sv-hex-section">
                <span class="sv-hex-label">{props.t("pipe_fallback_chain")}</span>
                <div class="sv-group-card">
                  <div class="sv-list-row">
                    <p class="sv-muted" style={{ "font-size": "12.5px", margin: "0" }}>{props.t("fb_page_desc")}</p>
                  </div>

                  <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "6px" }}>
                    <div class="sv-row sv-space">
                      <span class="sv-row" style={{ gap: "6px", "min-width": "0" }}>
                        <span class="sv-mini-tag">{props.t("fb_primary_current")}</span>
                        <ProviderLogo id={pipeCfg().translation_provider_id} size={15} />
                        <span class="sv-mono sv-ellipsis" dir="ltr" style={{ "font-size": "12px" }}>
                          {formatRouteLabel(
                            pipeCfg().translation_provider_id,
                            pipeCfg().translation_model,
                            pipeCfg().translation_variant,
                          )}
                        </span>
                        <Show when={unavailableReason(pipeCfg().translation_provider_id, pipeCfg().translation_model)}>
                          {(reason) => (
                            <span class="sv-mini-tag is-coral" title={reason()}>
                              Unavailable
                            </span>
                          )}
                        </Show>
                      </span>
                      {(() => {
                        const ph = () =>
                          healthFor(
                            pipeCfg().translation_provider_id,
                            pipeCfg().translation_model,
                            pipeCfg().translation_variant,
                          )
                        const threshold = () => pipeCfg().promote_after_failures ?? 4
                        const inCooldown = () => {
                          const h = ph()
                          return Boolean(h && h.cooldown_until * 1000 > fbNowMs())
                        }
                        return (
                          <span class="sv-muted" style={{ "font-size": "12px" }} title={ph()?.last_error ?? ""}>
                            {inCooldown()
                              ? `${props.t("fb_cooldown")} (~${Math.ceil((ph()!.cooldown_until * 1000 - fbNowMs()) / 60000)}m)`
                              : fbStreak() > 0
                                ? threshold() > 0
                                  ? `${props.t("fb_fail_streak")}: ${fbStreak()}/${threshold()}`
                                  : `${props.t("fb_fail_streak")}: ${fbStreak()}`
                                : props.t("fb_health_ok")}
                          </span>
                        )
                      })()}
                    </div>
                  </div>

                  <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "8px" }}>
                    <div class="sv-row sv-space">
                      <strong>{props.t("pipe_fallback_chain")}</strong>
                      <button
                        type="button"
                        class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => setCloudPickTarget("fallback")}
                      >
                        + {props.t("hub_add")}
                      </button>
                    </div>
                    <p class="sv-muted" style={{ "font-size": "12px" }}>{props.t("fb_order_hint")}</p>
                    <Show
                      when={(pipeCfg().fallback_chain ?? []).length > 0}
                      fallback={<span class="sv-muted" style={{ "font-size": "12px" }}>{props.t("pipe_fallback_empty")}</span>}
                    >
                      <For each={pipeCfg().fallback_chain ?? []}>
                        {(hop, idx) => {
                          const h = () => healthFor(hop.provider_id, hop.model, hop.variant)
                          return (
                            <div class="sv-row sv-space" style={{ gap: "6px" }}>
                              <span class="sv-row" style={{ gap: "6px" }}>
                                <span class="sv-mini-tag">#{idx() + 1}</span>
                                <ProviderLogo id={hop.provider_id} size={15} />
                                <span class="sv-mono sv-ellipsis" dir="ltr" style={{ "font-size": "12px" }}>
                                  {formatRouteLabel(hop.provider_id, hop.model, hop.variant)}
                                </span>
                                <Show when={unavailableReason(hop.provider_id, hop.model)}>
                                  {(reason) => (
                                    <span class="sv-mini-tag is-coral" title={reason()}>
                                      Unavailable
                                    </span>
                                  )}
                                </Show>
                                <Show when={!connectedIds().has(hop.provider_id)}>
                                  <span class="sv-mini-tag is-coral" title="This provider is not currently connected">
                                    Disconnected
                                  </span>
                                </Show>
                                <Show when={h()}>
                                  {(hh) => (
                                    <span class="sv-muted" style={{ "font-size": "11px" }} title={hh().last_error ?? ""}>
                                      {hh().cooldown_until * 1000 > fbNowMs()
                                        ? `${props.t("fb_cooldown")} (~${Math.ceil((hh().cooldown_until * 1000 - fbNowMs()) / 60000)}m)`
                                        : hh().fail_streak > 0
                                          ? `${props.t("fb_fail_streak")}: ${hh().fail_streak}`
                                          : props.t("fb_health_ok")}
                                    </span>
                                  )}
                                </Show>
                              </span>
                              <div class="sv-row" style={{ gap: "4px" }}>
                                <button
                                  type="button"
                                  class="sv-link-btn"
                                  aria-label="Move fallback up"
                                  disabled={idx() === 0}
                                  onClick={() => {
                                    const arr = [...(pipeCfg().fallback_chain ?? [])]
                                    const tmp = arr[idx() - 1]
                                    arr[idx() - 1] = arr[idx()]
                                    arr[idx()] = tmp
                                    void updatePipe(syncFallbackPatch(arr))
                                  }}
                                >
                                  ↑
                                </button>
                                <button
                                  type="button"
                                  class="sv-link-btn"
                                  aria-label="Move fallback down"
                                  disabled={idx() === (pipeCfg().fallback_chain ?? []).length - 1}
                                  onClick={() => {
                                    const arr = [...(pipeCfg().fallback_chain ?? [])]
                                    const tmp = arr[idx() + 1]
                                    arr[idx() + 1] = arr[idx()]
                                    arr[idx()] = tmp
                                    void updatePipe(syncFallbackPatch(arr))
                                  }}
                                >
                                  ↓
                                </button>
                                <button
                                  type="button"
                                  class="sv-link-btn"
                                  aria-label="Remove fallback"
                                  onClick={() => {
                                    const arr = (pipeCfg().fallback_chain ?? []).filter((_, i) => i !== idx())
                                    void updatePipe(syncFallbackPatch(arr))
                                  }}
                                >
                                  ×
                                </button>
                              </div>
                            </div>
                          )
                        }}
                      </For>
                    </Show>
                  </div>

                  <div class="sv-list-row">
                    <div class="sv-list-row__main">
                      <strong>{props.t("fb_threshold")}</strong>
                      <span class="sv-muted">
                        {(pipeCfg().promote_after_failures ?? 4) > 0
                          ? props.t("fb_promote_rule").replace("{n}", String(pipeCfg().promote_after_failures ?? 4))
                          : props.t("fb_promote_rule_off")}
                      </span>
                    </div>
                    <GlassSelect
                      id="set-promote-after"
                      ariaLabel={props.t("fb_threshold")}
                      size="sm"
                      minMenuWidth={110}
                      align="end"
                      value={String(pipeCfg().promote_after_failures ?? 4)}
                      options={[
                        { value: "0", label: props.t("fb_threshold_off") },
                        { value: "2", label: "2" },
                        { value: "3", label: "3" },
                        { value: "4", label: "4" },
                        { value: "5", label: "5" },
                        { value: "8", label: "8" },
                      ]}
                      onChange={(v) => void updatePipe({ promote_after_failures: Number(v) })}
                    />
                  </div>

                  <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "4px" }}>
                    <Show
                      when={fbPromotionHistory().length > 0}
                      fallback={
                        <span class="sv-muted" style={{ "font-size": "12px" }}>
                          {props.t("fb_last_promotion")}:{" "}
                          {fbLastPromotion()
                            ? `${formatRouteLabel(fbLastPromotion()!.from_provider_id, fbLastPromotion()!.from_model)} → ${formatRouteLabel(fbLastPromotion()!.to_provider_id, fbLastPromotion()!.to_model)} (${formatPromotionTime(fbLastPromotion()!.ts)})`
                            : props.t("fb_none")}
                        </span>
                      }
                    >
                      <span class="sv-muted" style={{ "font-size": "12px", "font-weight": "600" }}>
                        {props.t("fb_recent_promotions")}
                      </span>
                      <For each={fbPromotionHistory().slice(0, 5)}>
                        {(rec) => (
                          <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11.5px" }}>
                            {formatPromotionTime(rec.ts)} · {formatRouteLabel(rec.from_provider_id, rec.from_model)} → {formatRouteLabel(rec.to_provider_id, rec.to_model)}
                          </span>
                        )}
                      </For>
                    </Show>
                  </div>
                </div>
              </div>
            </Show>

              <CloudModelPickerModal
                open={cloudPickTarget() !== null}
                nested
                initialType={cloudPickTarget() === "asr" ? "transcription" : "chat"}
                connectedProviderIds={connectedIds()}
                forceConnectedOnly={cloudPickTarget() === "fallback"}
                selectedKey={
                  cloudPickTarget() === "asr"
                    ? `${pipeCfg().asr_provider_id}/${pipeCfg().asr_model}`
                    : cloudPickTarget() === "translation"
                      ? `${pipeCfg().translation_provider_id}/${pipeCfg().translation_model}`
                      : undefined
                }
                t={props.t}
                onClose={() => setCloudPickTarget(null)}
                onSelect={(model, variant) => {
                  const target = cloudPickTarget()
                  if (target === "asr") {
                    void updatePipe({ asr_tier: "cloud-api", asr_provider_id: model.provider_id, asr_model: model.id })
                  } else if (target === "translation") {
                    void updatePipe({
                      translation_tier: "cloud-api",
                      translation_provider_id: model.provider_id,
                      translation_model: model.id,
                      translation_variant: variant ?? null,
                    })
                  } else if (target === "fallback") {
                    const pickKey = routeMatchKey(model.provider_id, model.id, variant)
                    const primaryKey = routeMatchKey(
                      pipeCfg().translation_provider_id,
                      pipeCfg().translation_model,
                      pipeCfg().translation_variant,
                    )
                    if (pickKey === primaryKey) {
                      props.onToast(props.t("fb_already_primary"))
                      return
                    }
                    const chain = [...(pipeCfg().fallback_chain ?? [])]
                    if (chain.some((c) => routeMatchKey(c.provider_id, c.model, c.variant) === pickKey)) {
                      props.onToast(props.t("fb_already_in_chain"))
                      return
                    }
                    chain.push({ provider_id: model.provider_id, model: model.id, variant: variant ?? null })
                    void updatePipe(syncFallbackPatch(chain))
                  } else if (target === "lookup") {
                    void updatePipe({ lookup_ref: `${model.provider_id}/${model.id}${variant ? `#${variant}` : ""}` })
                  } else if (target === "retranslate") {
                    void updatePipe({ retranslate_ref: `${model.provider_id}/${model.id}${variant ? `#${variant}` : ""}` })
                  }
                }}
                onConnectProvider={() => {
                  props.onOpenHub("cloud-api")
                  props.onClose()
                }}
              />

            {/* TAB: SESSION HISTORY & PER-SESSION SPEAKERS */}
            <Show when={tab() === "sessions"}>
              <SessionHistorySection t={props.t} onToast={props.onToast} />
            </Show>

            {/* TAB 5: SYSTEM & INTEGRATIONS (AUTOSTART, OBS/QR, ANKI, MCP) */}
            <Show when={tab() === "system"}>
              <div class="sv-settings-row">
                <div>
                  <strong>{props.t("live_autostart")}</strong>
                  <p class="sv-muted">{props.t("sys_autostart_desc")}</p>
                </div>
                <button
                  type="button"
                  role="switch"
                  aria-label={props.t("live_autostart")}
                  aria-checked={autostart()}
                  class={`${glassClass("gray", { button: true })} g-switch`}
                  onClick={async () => {
                    const next = !autostart()
                    const r = await daemon.autostartSet(next)
                    if (r.ok) {
                      setAutostart(Boolean(r.data?.enabled))
                      props.onToast(`Windows Autostart: ${next ? "Enabled" : "Disabled"}`)
                    }
                  }}
                >
                  <span class="g-switch__thumb" />
                </button>
              </div>

              {/* Global Movie Subtitle Hotkeys Cheat-Sheet */}
              <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                <div class="sv-row sv-space">
                  <strong>{props.t("sys_hotkeys_title")}</strong>
                  <span class={`${glassClass("mint", { still: true })} sv-badge`}>{props.t("sys_badge_native")}</span>
                </div>
                <div class="sv-hotkey-grid">
                  <div class="sv-hotkey-row">
                    <span>{props.t("sys_hk_pause")}</span>
                    <kbd class="sv-kbd" dir="ltr">Ctrl + Alt + P</kbd>
                  </div>
                  <div class="sv-hotkey-row">
                    <span>{props.t("sys_hk_lock")}</span>
                    <kbd class="sv-kbd" dir="ltr">Ctrl + Alt + L</kbd>
                  </div>
                  <div class="sv-hotkey-row">
                    <span>{props.t("sys_hk_hide")}</span>
                    <kbd class="sv-kbd" dir="ltr">Ctrl + Alt + H</kbd>
                  </div>
                  <div class="sv-hotkey-row">
                    <span>{props.t("sys_hk_mode")}</span>
                    <kbd class="sv-kbd" dir="ltr">Ctrl + Alt + M</kbd>
                  </div>
                  <div class="sv-hotkey-row">
                    <span>{props.t("sys_hk_clear")}</span>
                    <kbd class="sv-kbd" dir="ltr">Ctrl + Alt + C</kbd>
                  </div>
                </div>
              </div>

              {/* Crash & Hang Watchdog Health + One-Click Recovery */}
              <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                <div class="sv-row sv-space">
                  <div>
                    <div class="sv-row" style={{ gap: "8px" }}>
                      <strong>{props.t("sys_watchdog_title")}</strong>
                      <span
                        class={`sv-mini-tag ${
                          watchdogInfo()?.healthy !== false ? "is-green" : "is-coral"
                        }`}
                      >
                        {watchdogInfo()?.healthy !== false
                          ? `✓ ${props.t("sys_watchdog_healthy")}`
                          : props.t("sys_watchdog_degraded")}
                      </span>
                    </div>
                    <Show when={watchdogInfo()}>
                      {(wd) => (
                        <p class="sv-muted sv-mono" dir="ltr">
                          Panics: {wd().panic_count} · Stalls: {wd().stall_count} · Recoveries: {wd().recovery_count}
                          {wd().unclean_exit_detected ? " · unclean previous exit" : ""}
                        </p>
                      )}
                    </Show>
                  </div>
                  <div class="sv-row" style={{ gap: "6px" }}>
                    <button
                      type="button"
                      disabled={recoverBusy()}
                      class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={async () => {
                        setRecoverBusy(true)
                        try {
                          const r = await daemon.systemRecover(false)
                          await loadAll()
                          props.onToast(r.ok ? props.t("toast_resumed") : "Recover failed")
                        } finally {
                          setRecoverBusy(false)
                        }
                      }}
                    >
                      {props.t("sys_watchdog_recover_soft")}
                    </button>
                    <button
                      type="button"
                      disabled={recoverBusy()}
                      class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={async () => {
                        setRecoverBusy(true)
                        try {
                          const r = await daemon.systemRecover(true)
                          await loadAll()
                          props.onToast(r.ok ? props.t("toast_resumed") : "Hard reload failed")
                        } finally {
                          setRecoverBusy(false)
                        }
                      }}
                    >
                      {props.t("sys_watchdog_recover_hard")}
                    </button>
                  </div>
                </div>
              </div>

              {/* Combined Process Memory & GPU Worker Health */}
              <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                <div class="sv-row sv-space">
                  <div>
                    <strong>{props.t("sys_mem_title")}</strong>
                    <p class="sv-muted sv-mono">
                      <Show when={memSnap()} fallback={props.t("sys_mem_loading")}>
                        {(m) => (
                          <span dir="ltr">
                            App RAM: {Math.round(m().daemon_rss_mb)} MB · Worker RAM: {Math.round(m().worker_rss_mb)} MB · Combined: {Math.round(m().combined_rss_mb)} MB
                            {m().vram_total_mb > 0
                              ? ` · VRAM: ${(m().vram_used_mb / 1024).toFixed(1)}/${(m().vram_total_mb / 1024).toFixed(1)} GB`
                              : ""}
                          </span>
                        )}
                      </Show>
                    </p>
                  </div>
                  <button
                    type="button"
                    disabled={workerBusy()}
                    class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={async () => {
                      setWorkerBusy(true)
                      try {
                        const r = await daemon.workerRestart()
                        const mem = await daemon.systemMemory()
                        if (mem?.ok) setMemSnap(mem)
                        props.onToast(r.ok && r.data?.ok ? "GPU Worker restarted cleanly" : (r.data?.error ?? "Restart failed"))
                      } finally {
                        setWorkerBusy(false)
                      }
                    }}
                  >
                    {workerBusy() ? props.t("sys_worker_restarting") : props.t("sys_worker_restart")}
                  </button>
                </div>
              </div>

              <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                <div class="sv-row sv-space">
                  <strong>{props.t("obs_title")}</strong>
                  <span class={`${glassClass("green", { still: true })} sv-badge`}>{props.t("sys_badge_sse")}</span>
                </div>
                <div class="sv-row">
                  <input class="sv-input sv-mono" dir="ltr" style={{ flex: "1", "text-align": "left" }} readOnly value={qrUrl()} />
                  <button
                    type="button"
                    class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => void copyText(qrUrl(), "OBS URL")}
                  >
                    {props.t("live_copy_obs")}
                  </button>
                  <button
                    type="button"
                    class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => void pushPreviewCue()}
                  >
                    {props.t("live_push_test")}
                  </button>
                </div>
                <Show when={qrSvg()}>
                  <div class="sv-row" style={{ "justify-content": "center", padding: "6px 0" }} innerHTML={safeQrSvg(qrSvg())} />
                </Show>
              </div>

              <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                <div class="sv-row sv-space">
                  <strong>{props.t("sys_anki_title")}</strong>
                  <button
                    type="button"
                    class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={async () => {
                      const r = await daemon.ankiTest()
                      const msg = r.ok && r.data?.ok ? `Connected (v${r.data.version ?? 6})` : (r.data?.error ?? "Unreachable")
                      setAnkiStatus(msg)
                      props.onToast(`AnkiConnect: ${msg}`)
                    }}
                  >
                    {props.t("sys_anki_test")}
                  </button>
                </div>
                <Show when={ankiStatus()}>
                  <p class="sv-muted sv-mono">{ankiStatus()}</p>
                </Show>
              </div>

              {/* AI Agent MCP Server (Stdio + Opt-In Local Streamable HTTP) */}
              <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                <div class="sv-row sv-space">
                  <div class="sv-row" style={{ gap: "8px", "flex-wrap": "wrap" }}>
                    <strong>{props.t("sys_mcp_title")}</strong>
                    <span class={`${glassClass("mint", { still: true })} sv-badge`}>
                      {props.t("sys_mcp_badge_ro")}
                    </span>
                    <Show when={mcpInfo()}>
                      {(info) => (
                        <span class="sv-mini-tag is-green" dir="ltr">
                          MCP {info().protocol_version}
                        </span>
                      )}
                    </Show>
                  </div>
                  <button
                    type="button"
                    disabled={mcpCheckBusy()}
                    class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={async () => {
                      setMcpCheckBusy(true)
                      try {
                        const r = await daemon.mcpSelfCheck()
                        if (r.ok && r.data) {
                          setMcpCheck(r.data)
                          props.onToast(
                            r.data.ok
                              ? `${props.t("sys_mcp_check_pass")} (${r.data.tool_count} tools)`
                              : props.t("sys_mcp_check_fail"),
                          )
                        } else {
                          props.onToast(props.t("sys_mcp_check_fail"))
                        }
                      } finally {
                        setMcpCheckBusy(false)
                      }
                    }}
                  >
                    {mcpCheckBusy() ? props.t("sys_mcp_testing") : props.t("sys_mcp_test")}
                  </button>
                </div>

                <p class="sv-muted">{props.t("sys_mcp_desc")}</p>

                <Show when={mcpInfo()}>
                  {(info) => (
                    <>
                      <p class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11.5px" }}>
                        {info().tool_count} tools · {info().resource_count} resources · {info().resource_template_count} templates · {info().prompt_count} prompts
                      </p>

                      <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                        <input
                          class="sv-input sv-mono"
                          dir="ltr"
                          style={{ flex: "1", "min-width": "200px", "text-align": "left" }}
                          readOnly
                          value={`${info().cli_path} mcp`}
                        />
                        <button
                          type="button"
                          class={`${glassClass("teal", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void copyText(info().configs.claude_desktop, "Claude / Cursor MCP JSON")}
                        >
                          {props.t("sys_mcp_copy_claude")}
                        </button>
                        <button
                          type="button"
                          class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void copyText(info().configs.vscode, "VS Code MCP JSON")}
                        >
                          {props.t("sys_mcp_copy_vscode")}
                        </button>
                      </div>

                      <div class="sv-settings-row" style={{ "margin-top": "8px", padding: "6px 0 0" }}>
                        <div>
                          <strong style={{ "font-size": "12.5px" }}>{props.t("sys_mcp_http_title")}</strong>
                          <p class="sv-muted" style={{ "font-size": "11.5px" }}>{props.t("sys_mcp_http_desc")}</p>
                        </div>
                        <button
                          type="button"
                          role="switch"
                          aria-label={props.t("sys_mcp_http_title")}
                          aria-checked={info().http_enabled}
                          disabled={mcpHttpBusy()}
                          class={`${glassClass(info().http_enabled ? "mint" : "gray", { button: true })} g-switch`}
                          onClick={async () => {
                            const next = !info().http_enabled
                            setMcpHttpBusy(true)
                            try {
                              const r = await daemon.mcpHttpToggle(next)
                              if (r.ok) {
                                const fresh = await daemon.mcpInfo()
                                if (fresh?.ok) setMcpInfo(fresh)
                                props.onToast(
                                  `Streamable HTTP MCP (/mcp): ${next ? "Enabled (localhost only)" : "Disabled"}`,
                                )
                              }
                            } finally {
                              setMcpHttpBusy(false)
                            }
                          }}
                        >
                          <span class="g-switch__thumb" />
                        </button>
                      </div>

                      <Show when={info().http_enabled}>
                        <div class="sv-row" style={{ gap: "6px", "margin-top": "6px" }}>
                          <input
                            class="sv-input sv-mono"
                            dir="ltr"
                            style={{ flex: "1", "text-align": "left" }}
                            readOnly
                            value={info().http_url}
                          />
                          <button
                            type="button"
                            class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                            onClick={() => void copyText(info().configs.http_streamable, "Streamable HTTP MCP JSON")}
                          >
                            {props.t("sys_mcp_copy_http")}
                          </button>
                        </div>
                      </Show>
                    </>
                  )}
                </Show>

                <Show when={mcpCheck()}>
                  {(chk) => (
                    <p
                      class={`sv-mono ${chk().ok ? "sv-muted" : ""}`}
                      dir="ltr"
                      style={{ "font-size": "11px", "margin-top": "6px" }}
                    >
                      {chk().ok ? "✓" : "✗"} {chk().ok ? props.t("sys_mcp_check_pass") : props.t("sys_mcp_check_fail")} ·{" "}
                      {chk().checks.filter(([, ok]) => ok).length}/{chk().checks.length} checks ·{" "}
                      DB: {chk().database_connected ? "ready" : "empty"} · Live: {chk().live_attached ? "attached" : "offline"}
                    </p>
                  )}
                </Show>
              </div>

              {/* Live Diagnostics & Error Log Viewer */}
              <div class={`${glassClass("gray", { still: true })} sv-item-card`}>
                <div class="sv-row sv-space">
                  <div class="sv-row" style={{ gap: "8px" }}>
                    <strong>{props.t("sys_diag_title")}</strong>
                    <Show when={diagErrorCount() > 0}>
                      <span class={`${glassClass("coral", { still: true })} sv-badge`}>
                        {diagErrorCount()} {props.t("sys_diag_errors")}
                      </span>
                    </Show>
                  </div>
                  <div class="sv-row" style={{ gap: "6px" }}>
                    <button
                      type="button"
                      class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={() => void refreshLogs()}
                    >
                      {props.t("sys_diag_refresh")}
                    </button>
                    <button
                      type="button"
                      class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={() =>
                        void copyText(
                          diagEvents()
                            .map((e) => `[${e.level.toUpperCase()}][${e.source}] ${e.message}${e.detail ? ` — ${e.detail}` : ""}`)
                            .join("\n"),
                          "Diagnostic logs",
                        )
                      }
                    >
                      {props.t("sys_diag_copy")}
                    </button>
                    <button
                      type="button"
                      class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={async () => {
                        await daemon.diagnosticsClear()
                        setDiagEvents([])
                        setDiagErrorCount(0)
                      }}
                    >
                      {props.t("sys_diag_clear")}
                    </button>
                  </div>
                </div>

                <div class="sv-diag-list sv-selectable">
                  <For
                    each={diagEvents()}
                    fallback={<p class="sv-muted">{props.t("sys_diag_empty")}</p>}
                  >
                    {(ev) => (
                      <div class={`sv-diag-item is-${ev.level}`}>
                        <div class="sv-row sv-space">
                          <strong style={{ "font-size": "12px" }}>
                            [{ev.source.toUpperCase()}] {ev.message}
                          </strong>
                          <span class="sv-muted sv-mono" style={{ "font-size": "10.5px" }}>
                            {new Date(ev.ts * 1000).toLocaleTimeString()}
                          </span>
                        </div>
                        <Show when={ev.detail}>
                          <div class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px", "word-break": "break-word" }}>
                            {ev.detail}
                          </div>
                        </Show>
                        <Show when={ev.fix_hint}>
                          <div class="sv-diag-fix">{props.t("sys_diag_fix")} {ev.fix_hint}</div>
                        </Show>
                      </div>
                    )}
                  </For>
                </div>
              </div>
            </Show>

            {/* TAB 8: ABOUT SEAVOICE */}
            <Show when={tab() === "about"}>
              <AboutSection t={props.t} onToast={props.onToast} />
            </Show>
          </div>
        </div>
      </div>
    </div>
    </Portal>
  )
}
