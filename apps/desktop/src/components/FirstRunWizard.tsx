import { createSignal, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon, type PipelineConfig } from "../lib/daemon.js"
import { GlassSelect } from "./GlassSelect.js"

export const FIRST_RUN_KEY = "seavoice_first_run_done"

const CLOUD_PROVIDERS = [
  { id: "openai", label: "OpenAI" },
  { id: "anthropic", label: "Anthropic" },
  { id: "google", label: "Google Gemini" },
  { id: "deepseek", label: "DeepSeek" },
  { id: "openrouter", label: "OpenRouter" },
  { id: "groq", label: "Groq" },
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
  const [providerId, setProviderId] = createSignal<string>("openai")
  const [apiKey, setApiKey] = createSignal("")
  const [busy, setBusy] = createSignal(false)
  const [error, setError] = createSignal<string | null>(null)
  const [soundState, setSoundState] = createSignal<"idle" | "played" | "failed">("idle")
  const [localState, setLocalState] = createSignal<"idle" | "checking" | "online" | "offline">("idle")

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

  const connectCloud = async () => {
    const key = apiKey().trim()
    if (!key) {
      setError(props.t("wizard_key_required"))
      return
    }
    setBusy(true)
    setError(null)
    try {
      const res = await daemon.vaultConnect({ provider_id: providerId(), api_key: key })
      if (!res?.ok || !res.data?.ok) {
        setError(res?.data?.error || props.t("wizard_cloud_failed"))
        return
      }
      let cfg = props.pipeSummary
      if (cfg) {
        const next: PipelineConfig = {
          ...cfg,
          translation_tier: "cloud-api",
          translation_provider_id: providerId(),
        }
        const saved = await daemon.pipelineSet(next)
        if (saved?.data?.config) cfg = saved.data.config
      }
      props.onToast(props.t("wizard_cloud_connected"))
      finish(cfg)
    } catch {
      setError(props.t("wizard_cloud_failed"))
    } finally {
      setBusy(false)
    }
  }

  return (
    <Portal>
      <div class="sv-splash-backdrop" role="dialog" aria-modal="true" aria-label={props.t("wizard_title")}>
        <div class={`${glassClass("white", { still: true })} sv-splash-card`}>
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
              <GlassSelect
                id="wizard-provider"
                ariaLabel={props.t("wizard_provider")}
                size="md"
                value={providerId()}
                options={CLOUD_PROVIDERS.map((p) => ({ value: p.id, label: p.label }))}
                onChange={(val) => setProviderId(val)}
              />
            </div>
            <div class="sv-field">
              <label for="wizard-api-key">{props.t("wizard_api_key")}</label>
              <input
                id="wizard-api-key"
                class="sv-input"
                type="password"
                autocomplete="off"
                placeholder={props.t("wizard_api_key_ph")}
                value={apiKey()}
                onInput={(e) => setApiKey(e.currentTarget.value)}
              />
            </div>
            <p class="sv-muted" style={{ "font-size": "12px" }}>
              {props.t("wizard_key_privacy")}
            </p>
          </Show>

          <Show when={error()}>
            {(err) => (
              <div class={`${glassClass("coral", { still: true })} sv-inline-error`}>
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
