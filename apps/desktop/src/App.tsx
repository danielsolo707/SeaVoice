import { createEffect, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import {
  applyMode,
  applyTheme,
  foley,
  glassClass,
  initSeaGlassRuntime,
  restoreSavedTheme,
  THEME_LIST,
  type ModeId,
  type ThemeId,
} from "@seavoice/sea-glass-kit"
import type { ComputeTier } from "@seavoice/protocol"
import { isRtl, STRINGS, type LangCode } from "./i18n/index.js"
import { LiveWorkspace } from "./workspaces/LiveWorkspace.js"
import { DictateWorkspace } from "./workspaces/DictateWorkspace.js"
import { MeetingsWorkspace } from "./workspaces/MeetingsWorkspace.js"
import { OcrWorkspace } from "./workspaces/OcrWorkspace.js"
import { DubbingWorkspace } from "./workspaces/DubbingWorkspace.js"
import { ComputeHubWorkspace } from "./workspaces/ComputeHubWorkspace.js"

type WorkspaceId = "live" | "dictate" | "meetings" | "ocr" | "dubbing" | "hub"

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
  const initLang: LangCode = qLang === "en" || qLang === "fa" || qLang === "zh" ? qLang : "en"
  const validWs: WorkspaceId[] = ["live", "dictate", "meetings", "ocr", "dubbing", "hub"]
  const initWs: WorkspaceId = validWs.includes(qWs as WorkspaceId) ? (qWs as WorkspaceId) : "live"
  const initTier: ComputeTier =
    qTier === "local" || qTier === "cloud-api" || qTier === "cloud-gpu" ? qTier : "local"

  const [theme, setTheme] = createSignal<ThemeId>(initTheme)
  const [mode, setMode] = createSignal<ModeId>(initMode)
  const [lang, setLang] = createSignal<LangCode>(initLang)
  const [soundOn, setSoundOn] = createSignal(foley.isEnabled())
  const [workspace, setWorkspace] = createSignal<WorkspaceId>(initWs)
  const [activeTier, setActiveTier] = createSignal<ComputeTier>(initTier)
  const [toast, setToast] = createSignal<string | null>(null)
  let toastTimer: ReturnType<typeof setTimeout> | undefined

  if (qRoom) applyTheme(initTheme)
  if (qMode) applyMode(initMode)

  const t = (key: string) => STRINGS[lang()][key] ?? STRINGS.en[key] ?? key

  const showToast = (msg: string) => {
    setToast(msg)
    if (toastTimer) clearTimeout(toastTimer)
    toastTimer = setTimeout(() => setToast(null), 3600)
  }

  createEffect(() => {
    const rtl = isRtl(lang())
    document.documentElement.lang = lang()
    document.documentElement.dir = rtl ? "rtl" : "ltr"
  })

  onMount(() => {
    const teardown = initSeaGlassRuntime()
    onCleanup(teardown)
  })

  const syncOverlayTheme = (nextTheme: ThemeId, nextMode: ModeId) => {
    void import("./lib/daemon.js").then(async ({ daemon }) => {
      const cur = await daemon.overlayPrefsGet()
      await daemon.overlayPrefsSet({
        layout_mode: cur?.layout_mode ?? "rollup",
        font_size: cur?.font_size ?? 17,
        opacity: cur?.opacity ?? 0.94,
        theme: nextTheme,
        mode: nextMode,
      })
    })
  }

  const navItems: ReadonlyArray<{ id: WorkspaceId; labelKey: string; slot: "mint" | "blue" | "teal" | "amber" | "magenta" | "green" }> = [
    { id: "live", labelKey: "ws_live", slot: "mint" },
    { id: "dictate", labelKey: "ws_dictate", slot: "blue" },
    { id: "meetings", labelKey: "ws_meetings", slot: "teal" },
    { id: "ocr", labelKey: "ws_ocr", slot: "amber" },
    { id: "dubbing", labelKey: "ws_dubbing", slot: "magenta" },
    { id: "hub", labelKey: "ws_hub", slot: "green" },
  ]

  return (
    <div class="sv-shell">
      <header class="sv-topbar">
        <div class="sv-brand">
          <div class={`${glassClass("mint", { still: true })} sv-brand__mark`} aria-hidden="true">
            SV
          </div>
          <div>
            <h1 class="sv-brand__title">SeaVoice</h1>
            <p class="sv-brand__sub">{t("app_sub")}</p>
          </div>
        </div>

        <div class="sv-controls-row">
          {/* Authentic Sea Glass 3-room theme switcher */}
          <div class={`${glassClass("white")} g-theme-pill`} role="group" aria-label="Sea Glass Room">
            <For each={THEME_LIST}>
              {(item) => (
                <button
                  type="button"
                  class="g-theme-pill__swatch"
                  aria-pressed={theme() === item.id}
                  aria-label={item.label}
                  title={item.label}
                  style={{ "--a": item.swatchA, "--b": item.swatchB }}
                  onClick={(e) => {
                    setTheme(item.id)
                    applyTheme(item.id, { x: e.clientX, y: e.clientY })
                    syncOverlayTheme(item.id, mode())
                  }}
                />
              )}
            </For>
          </div>

          {/* Day / Dusk toggle (Sea Glass Dusk keeps glass pastel + dark ink) */}
          <button
            type="button"
            class={`${glassClass(mode() === "dusk" ? "blue" : "amber", { button: true, ripple: true })} g-btn g-btn--sm`}
            aria-pressed={mode() === "dusk"}
            onClick={(e) => {
              const next: ModeId = mode() === "day" ? "dusk" : "day"
              setMode(next)
              applyMode(next, { x: e.clientX, y: e.clientY })
              syncOverlayTheme(theme(), next)
            }}
          >
            {mode() === "day" ? t("mode_day") : t("mode_dusk")}
          </button>

          {/* Opt-in Web Audio Foley toggle (off by default per SKILL.md) */}
          <button
            type="button"
            class={`${glassClass(soundOn() ? "teal" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
            aria-pressed={soundOn()}
            onClick={() => {
              const next = !soundOn()
              setSoundOn(next)
              foley.setEnabled(next)
              if (next) foley.glassTap()
            }}
          >
            {t("foley_sound")}
          </button>

          {/* Language switcher (EN / FA RTL / ZH) */}
          <div class="sv-row" role="radiogroup" aria-label="Interface Language">
            {(["en", "fa", "zh"] as const).map((code) => (
              <button
                type="button"
                role="radio"
                aria-checked={lang() === code}
                class={`${glassClass(lang() === code ? "mint" : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => setLang(code)}
              >
                {code === "fa" ? "فارسی" : code === "zh" ? "中文" : "EN"}
              </button>
            ))}
          </div>
        </div>
      </header>

      {/* Primary Workspace Navigation Bar */}
      <nav class="sv-nav-strip" aria-label="Primary Workspaces">
        <div class={`${glassClass("white")} sv-nav-pills`}>
          <For each={navItems}>
            {(item) => {
              const active = () => workspace() === item.id
              return (
                <button
                  type="button"
                  aria-current={active() ? "page" : undefined}
                  class={`sv-nav-btn ${active() ? `${glassClass(item.slot, { button: true, ripple: true })} is-active` : ""}`}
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

        {/* Always-visible 3-Tier Compute Quick Pill */}
        <button
          type="button"
          class={`${glassClass(
            activeTier() === "local" ? "mint" : activeTier() === "cloud-api" ? "blue" : "magenta",
            { button: true, ripple: true },
          )} g-btn g-btn--sm`}
          onClick={() => setWorkspace("hub")}
        >
          Compute:{" "}
          {activeTier() === "local"
            ? t("tier_local")
            : activeTier() === "cloud-api"
              ? t("tier_cloud_api")
              : t("tier_cloud_gpu")}
        </button>
      </nav>

      <main class="sv-main">
        <Show when={workspace() === "live"}>
          <LiveWorkspace
            t={t}
            activeTier={activeTier()}
            onOpenHub={(tier) => {
              setActiveTier(tier)
              setWorkspace("hub")
            }}
            onToast={showToast}
          />
        </Show>
        <Show when={workspace() === "dictate"}>
          <DictateWorkspace t={t} onToast={showToast} />
        </Show>
        <Show when={workspace() === "meetings"}>
          <MeetingsWorkspace t={t} onToast={showToast} />
        </Show>
        <Show when={workspace() === "ocr"}>
          <OcrWorkspace t={t} onToast={showToast} />
        </Show>
        <Show when={workspace() === "dubbing"}>
          <DubbingWorkspace t={t} onToast={showToast} />
        </Show>
        <Show when={workspace() === "hub"}>
          <ComputeHubWorkspace
            t={t}
            activeTier={activeTier()}
            setActiveTier={setActiveTier}
            onToast={showToast}
          />
        </Show>
      </main>

      <div class="sv-toast-region" aria-live="polite" aria-atomic="true">
        <Show when={toast()}>
          {(msg) => (
            <div class={`${glassClass("gray")} g-toast`} role="status">
              <span>{msg()}</span>
            </div>
          )}
        </Show>
      </div>
    </div>
  )
}
