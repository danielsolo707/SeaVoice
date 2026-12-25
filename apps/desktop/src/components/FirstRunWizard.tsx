import { createSignal, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon, type CatalogProviderItem, type PipelineConfig, type VerifyReport } from "../lib/daemon.js"
import { lockBodyScroll } from "../lib/scrollLock.js"
import { registerModalLayer } from "../lib/focusTrap.js"
import { GlassSelect } from "./GlassSelect.js"
import { ProviderLogo } from "./providers/ProviderLogo.js"

export const FIRST_RUN_KEY = "seavoice_first_run_done"

const FALLBACK_CLOUD_PROVIDERS = [
  { id: "openai", label: "OpenAI", defaultModel: "gpt-4o-mini" },
  { id: "anthropic", label: "Anthropic", defaultModel: "claude-sonnet-4-5" },
  { id: "google", label: "Google Gemini", defaultModel: "gemini-2.5-flash" },
  { id: "deepseek", label: "DeepSeek", defaultModel: "deepseek-chat" },
  { id: "openrouter", label: "OpenRouter", defaultModel: "google/gemini-2.5-flash" },
  { id: "groq", label: "Groq", defaultModel: "llama-3.3-70b-versatile" },
] as const

type Path = "choose" | "local" | "cloud"

interface Props {
  t: (k: string) => string
  pipeSummary: PipelineConfig | null
  onDone: (cfg: PipelineConfig | null) => void
  onSkip: () => void
  onOpenLocalSettings: () => void
  onToast: (msg: string) => void
}

export function FirstRunWizard(props: Props) {
  const [path, setPath] = createSignal<Path>("choose")
  const [providers, setProviders] = createSignal<Array<{ id: string; label: string; defaultModel?: string }>>(
    FALLBACK_CLOUD_PROVIDERS.map((p) => ({ ...p })),
  )
  const [providerId, setProviderId] = createSignal<string>("openai")
  const [apiKey, setApiKey] = createSignal("")
  const [defaultModel, setDefaultModel] = createSignal("gpt-4o-mini")
  const [busy, setBusy] = createSignal(false)
  const [verifying, setVerifying] = createSignal(false)
  const [verifyReport, setVerifyReport] = createSignal<VerifyReport | null>(null)
  const [error, setError] = createSignal<string | null>(null)
  const [soundState, setSoundState] = createSignal<"idle" | "played" | "failed">("idle")
  const [localState, setLocalState] = createSignal<"idle" | "checking" | "online" | "offline">("idle")

  let selectSeq = 0
  let wizardCardRef: HTMLDivElement | undefined
  const cloudAccounts = new Map<string, string>()

  const responseErrorText = (data: unknown): string => {
    if (data && typeof data === "object") {
      const raw = (data as { error?: unknown }).error
      if (typeof raw === "string" && raw.trim()) return raw
      if (raw && typeof raw === "object") {
        const msg = (raw as { message?: unknown }).message
        if (typeof msg === "string" && msg.trim()) return msg
      }
    }
    return ""
  }

  onMount(async () => {
    onCleanup(lockBodyScroll())
    onCleanup(registerModalLayer(() => wizardCardRef, () => skip()))
    const cat = await daemon.catalogProviders({ modality: "chat", limit: 40 })
    if (cat?.ok && cat.providers.length > 0) {
      const top = [...cat.providers]
        .filter((p: CatalogProviderItem) => !p.is_local && !p.is_subscription)
        .sort((a, b) => (a.featured_rank ?? 99) - (b.featured_rank ?? 99))
        .slice(0, 24)
        .map((p) => ({ id: p.id, label: p.name }))
      if (top.length > 0) {
        setProviders(top)
        // Never clobber a provider the user picked while the catalog request was in flight.
        if (selectSeq > 0) return
        const preferred = top.find((x) => x.id === providerId()) ?? top[0]
        void selectProvider(preferred.id)
      }
    }
  })

  const selectProvider = async (pid: string) => {
    const seq = ++selectSeq
    setProviderId(pid)
    setVerifyReport(null)
    setError(null)
    const fb = FALLBACK_CLOUD_PROVIDERS.find((p) => p.id === pid)?.defaultModel ?? ""
    setDefaultModel(fb)
    try {
      const models = await daemon.catalogProviderModels(pid, { type: "chat", limit: 1 })
      if (seq !== selectSeq) return
      if (models?.ok && models.models?.[0]?.id) {
        setDefaultModel(models.models[0].id)
      }
    } catch {
      // Keep the fallback default model when lookup fails.
    }
  }

  const finish = (cfg: PipelineConfig | null) => {
    localStorage.setItem(FIRST_RUN_KEY, "1")
    props.onDone(cfg)
  }

  const skip = () => {
    localStorage.setItem(FIRST_RUN_KEY, "1")
    props.onSkip()
  }

  const playTestSound = async () => {
    try {
      const Ctx = window.AudioContext || (window as unknown as { webkitAudioContext: typeof AudioContext }).webkitAudioContext
      const ctx = new Ctx()
      await ctx.resume()
      const notes = [523.25, 783.99]
      notes.forEach((freq, i) => {
        const osc = ctx.createOscillator()
        const gain = ctx.createGain()
        osc.type = "sine"
        osc.frequency.value = freq
        gain.gain.setValueAtTime(0.0001, ctx.currentTime + i * 0.22)
        gain.gain.exponentialRampToValueAtTime(0.18, ctx.currentTime + i * 0.22 + 0.03)
        gain.gain.exponentialRampToValueAtTime(0.0001, ctx.currentTime + i * 0.22 + 0.2)
        osc.connect(gain).connect(ctx.destination)
        osc.start(ctx.currentTime + i * 0.22)
        osc.stop(ctx.currentTime + i * 0.22 + 0.22)
      })
      setSoundState("played")
    } catch {
      setSoundState("failed")
    }
  }

  const checkLocal = async () => {
    setLocalState("checking")
    const res = await daemon.localProviders({ force: true })
    const lm = res?.providers?.find((p) => p.id === "lmstudio")
    setLocalState(lm?.online ? "online" : "offline")
  }

  const verifyCloud = async () => {
    const key = apiKey().trim()
    if (!key) {
      setError(props.t("wizard_key_required"))
      return
    }
    setVerifying(true)
    setError(null)
    setVerifyReport(null)
    try {
      const res = await daemon.providerTest({
        provider_id: providerId(),
        model_id: defaultModel().trim() || undefined,
        model_type: "chat",
        api_key: key,
      })
      if (res.data) setVerifyReport(res.data)
      if (!res.ok || !res.data?.ok) {
        setError(res.data?.error?.message || props.t("wizard_cloud_failed"))
      }
    } finally {
      setVerifying(false)
    }
  }

  const connectCloud = async () => {
    if (busy()) return
    const key = apiKey().trim()
    if (!key) {
      setError(props.t("wizard_key_required"))
      return
    }
    setBusy(true)
    setError(null)
    try {
      const pid = providerId()
      const model = defaultModel().trim()
      let existingAccountId = cloudAccounts.get(pid)
      if (!existingAccountId) {
        // Reuse an existing saved account for this provider instead of creating duplicate "Default" rows.
        const list = await daemon.vaultV2List(pid)
        if (list?.ok) {
          const existing = list.accounts.find((a) => a.active) ?? list.accounts[0]
          if (existing?.id) {
            existingAccountId = existing.id
            cloudAccounts.set(pid, existing.id)
          }
        }
      }
      const res = await daemon.vaultV2Upsert({
        ...(existingAccountId ? { id: existingAccountId } : {}),
        provider_id: pid,
        ...(existingAccountId ? {} : { label: "Default" }),
        api_key: key,
        default_models: model ? { translation: model } : undefined,
        activate: true,
      })
      if (!res.ok || !res.data?.ok) {
        setError(responseErrorText(res.data) || props.t("wizard_cloud_failed"))
        return
      }
      if (res.data.account?.id) cloudAccounts.set(pid, res.data.account.id)
      const cfg = props.pipeSummary ?? (await daemon.pipelineGet())
      if (!cfg) {
        setError("Could not load pipeline settings — try again.")
        return
      }
      const next: PipelineConfig = {
        ...cfg,
        translation_tier: "cloud-api",
        translation_provider_id: pid,
        ...(model ? { translation_model: model } : {}),
      }
      const saved = await daemon.pipelineSet(next)
      if (!saved.ok || !saved.data?.ok) {
        setError(responseErrorText(saved.data) || "Could not save pipeline settings — try again.")
        return
      }
      const savedCfg = saved.data.config ?? next
      props.onToast(props.t("wizard_cloud_connected"))
      finish(savedCfg)
    } catch {
      setError(props.t("wizard_cloud_failed"))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Portal>
      <div class="sv-splash-backdrop" role="dialog" aria-modal="true" aria-label={props.t("wizard_title")}>
        <div ref={wizardCardRef} class={`${glassClass("white", { still: true })} sv-splash-card`}>
          <div class="sv-splash-head">
            <div class={`${glassClass("mint", { still: true })} sv-splash-logo`} aria-hidden="true">
              SV
            </div>
            <div>
              <h2 class="sv-splash-title">{props.t("wizard_title")}</h2>
              <p class="sv-muted">{props.t("wizard_sub")}</p>
            </div>
          </div>

          <Show when={path() === "choose"}>
            <div class="sv-group-card">
              <button
                type="button"
                class="sv-list-row sv-list-row--interactive"
                style={{ width: "100%", "text-align": "start" }}
                onClick={() => setPath("local")}
              >
                <div class="sv-list-row__main">
                  <strong style={{ "font-size": "14px" }}>{props.t("wizard_local_title")}</strong>
                  <span class="sv-muted" style={{ "font-size": "12px" }}>
                    {props.t("wizard_local_desc")}
                  </span>
                </div>
              </button>
              <button
                type="button"
                class="sv-list-row sv-list-row--interactive"
                style={{ width: "100%", "text-align": "start" }}
                onClick={() => setPath("cloud")}
              >
                <div class="sv-list-row__main">
                  <strong style={{ "font-size": "14px" }}>{props.t("wizard_cloud_title")}</strong>
                  <span class="sv-muted" style={{ "font-size": "12px" }}>
                    {props.t("wizard_cloud_desc")}
                  </span>
                </div>
              </button>
            </div>
          </Show>

          <Show when={path() === "local"}>
            <p class="sv-muted" style={{ "font-size": "13px" }}>
              {props.t("wizard_local_steps")}
            </p>
            <div class="sv-row" style={{ gap: "8px", "flex-wrap": "wrap" }}>
              <button
                type="button"
                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                disabled={localState() === "checking"}
                onClick={() => void checkLocal()}
              >
                {localState() === "checking" ? props.t("wizard_checking") : props.t("wizard_check_local")}
              </button>
              <button
                type="button"
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={props.onOpenLocalSettings}
              >
                {props.t("wizard_open_local_settings")}
              </button>
            </div>
            <Show when={localState() === "online"}>
              <p class="sv-muted" style={{ "font-size": "12.5px" }}>
                {props.t("wizard_local_online")}
              </p>
            </Show>
            <Show when={localState() === "offline"}>
              <p class="sv-muted" style={{ "font-size": "12.5px" }}>
                {props.t("wizard_local_offline")}
              </p>
            </Show>
          </Show>

          <Show when={path() === "cloud"}>
            <div class="sv-field">
              <label for="wizard-provider">{props.t("wizard_provider")}</label>
              <div class="sv-row" style={{ gap: "8px" }}>
                <ProviderLogo id={providerId()} size={20} />
                <div style={{ flex: "1" }}>
                  <GlassSelect
                    id="wizard-provider"
                    ariaLabel={props.t("wizard_provider")}
                    size="md"
                    searchable
                    value={providerId()}
                    options={providers().map((p) => ({ value: p.id, label: p.label }))}
                    onChange={(val) => void selectProvider(val)}
                  />
                </div>
              </div>
            </div>
            <div class="sv-field">
              <label for="wizard-api-key">{props.t("wizard_api_key")}</label>
              <input
                id="wizard-api-key"
                dir="ltr"
                class="sv-input sv-mono"
                type="password"
                autocomplete="off"
                placeholder={props.t("wizard_api_key_ph")}
                value={apiKey()}
                onInput={(e) => {
                  setApiKey(e.currentTarget.value)
                  setVerifyReport(null)
                }}
              />
            </div>
            <div class="sv-field">
              <label for="wizard-model">{props.t("hub_default_model")}</label>
              <input
                id="wizard-model"
                dir="ltr"
                class="sv-input sv-mono"
                value={defaultModel()}
                onInput={(e) => {
                  setDefaultModel(e.currentTarget.value)
                  setVerifyReport(null)
                }}
              />
            </div>
            <Show when={verifyReport()?.ok}>
              <div class="sv-pmodal__report is-ok">
                <strong>Verified · {verifyReport()!.latency_ms}ms</strong>
                <Show when={verifyReport()!.sample_output}>
                  <span class="sv-muted">{verifyReport()!.sample_output}</span>
                </Show>
              </div>
            </Show>
            <p class="sv-muted" style={{ "font-size": "12px" }}>
              {props.t("wizard_key_privacy")}
            </p>
          </Show>

          <Show when={error()}>
            {(err) => (
              <div role="alert" class={`${glassClass("coral", { still: true })} sv-inline-error`}>
                <div class="sv-inline-error__body">
                  <p class="sv-muted" style={{ margin: 0, "font-size": "12.5px" }}>
                    {err()}
                  </p>
                </div>
              </div>
            )}
          </Show>

          <div class="sv-row sv-space" style={{ "flex-wrap": "wrap", gap: "8px" }}>
            <div class="sv-row" style={{ gap: "8px" }}>
              <button type="button" class="sv-link-btn" onClick={skip}>
                {props.t("wizard_skip")}
              </button>
              <button type="button" class="sv-link-btn" onClick={() => void playTestSound()}>
                {props.t("wizard_test_sound")}
              </button>
              <Show when={soundState() !== "idle"}>
                <span class="sv-muted" style={{ "font-size": "12px" }}>
                  {soundState() === "played" ? props.t("wizard_sound_ok") : props.t("wizard_sound_failed")}
                </span>
              </Show>
            </div>
            <div class="sv-row" style={{ gap: "8px" }}>
              <Show when={path() !== "choose"}>
                <button type="button" class="sv-link-btn" onClick={() => setPath("choose")}>
                  {props.t("wizard_back")}
                </button>
              </Show>
              <Show when={path() === "local"}>
                <button
                  type="button"
                  class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => finish(props.pipeSummary)}
                >
                  {props.t("wizard_finish")}
                </button>
              </Show>
              <Show when={path() === "cloud"}>
                <button
                  type="button"
                  class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                  disabled={verifying()}
                  onClick={() => void verifyCloud()}
                >
                  {verifying() ? props.t("wizard_checking") : props.t("local_test")}
                </button>
                <button
                  type="button"
                  class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                  disabled={busy()}
                  onClick={() => void connectCloud()}
                >
                  {busy() ? props.t("wizard_checking") : props.t("wizard_connect")}
                </button>
              </Show>
            </div>
          </div>
        </div>
      </div>
    </Portal>
  )
}
