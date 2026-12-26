import { createSignal, For, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon, openExternalUrl, type SystemPrereqs, type WorkerStatus } from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

const LINKS = [
  {
    key: "about_link_repo",
    url: "https://github.com/danielsolo707/SeaVoice",
    slot: "mint" as const,
  },
  {
    key: "about_link_creator",
    url: "https://github.com/danielsolo707",
    slot: "blue" as const,
  },
  {
    key: "about_link_releases",
    url: "https://github.com/danielsolo707/SeaVoice/releases",
    slot: "teal" as const,
  },
  {
    key: "about_link_issues",
    url: "https://github.com/danielsolo707/SeaVoice/issues",
    slot: "white" as const,
  },
] as const

const CREDITS = [
  { name: "Sea Glass UI", role: "Glassmorphic Design System & Tactile Foley" },
  { name: "transcribe.cpp & Hex", role: "Pure-Rust Native GGUF Speech Engine" },
  { name: "llama.cpp", role: "Vulkan / CPU Local GGUF Translation Server" },
  { name: "Silero VAD v6.2", role: "Real-Time Neural Voice Activity Detection" },
  { name: "WeSpeaker ResNet34-LM", role: "Per-Session Speaker Embedding (ONNX)" },
  { name: "ONNX Runtime", role: "DirectML / CPU Neural Inference" },
  { name: "models.dev & OpenCode", role: "Multi-Provider Cloud Model Catalog" },
  { name: "Tauri v2 & SolidJS", role: "Lightweight Native Desktop Shell & UI" },
] as const

export function AboutSection(props: Props) {
  const [version, setVersion] = createSignal("0.3.3")
  const [prereqs, setPrereqs] = createSignal<SystemPrereqs | null>(null)
  const [workerStat, setWorkerStat] = createSignal<WorkerStatus | null>(null)
  const [copied, setCopied] = createSignal(false)

  onMount(() => {
    void Promise.all([daemon.health(), daemon.systemPrereqs(), daemon.workerStatus()]).then(
      ([h, p, w]) => {
        if (h?.version) setVersion(h.version)
        if (p) setPrereqs(p)
        if (w) setWorkerStat(w)
      },
    )
  })

  const copySystemInfo = async () => {
    const p = prereqs()
    const w = workerStat()
    const lines = [
      `SeaVoice v${version()}`,
      `Vulkan Build: ${p?.vulkan_build_enabled ? "Yes" : "No"} | Vulkan Loader: ${p?.vulkan_dll_present ? "Present" : "Missing"}`,
      `GPU: ${p?.gpu_name || w?.health?.gpu_name || "Unknown"}`,
      `ASR Backend: ${w?.health?.backend || w?.backend || "unknown"} | Loaded ASR: ${(w?.health?.loaded_models ?? []).join(", ") || "none"}`,
      `Bundled Runtimes: VAD=${p?.vad_installed ? "ok" : "missing"}, llama-server=${p?.llama_server_installed ? "ok" : "missing"}, diarizer=${p?.diarizer_installed ? "ok" : "missing"}`,
      `Platform: ${navigator.userAgent}`,
    ].join("\n")
    try {
      await navigator.clipboard.writeText(lines)
      setCopied(true)
      props.onToast(props.t("about_copied_info"))
      setTimeout(() => setCopied(false), 2200)
    } catch {
      props.onToast("Clipboard permission denied")
    }
  }

  return (
    <div class="sv-hex-stack sv-about-root">
      {/* Brand & Project Hero */}
      <div class={`${glassClass("mint", { still: true })} sv-about-hero`}>
        <div class={`${glassClass("white", { still: true })} sv-about-hero__mark`} aria-hidden="true">
          SV
        </div>
        <div class="sv-about-hero__main">
          <div class="sv-row" style={{ gap: "8px", "flex-wrap": "wrap" }}>
            <h3 class="sv-about-hero__title">SeaVoice</h3>
            <span class="sv-mini-tag is-green sv-mono" dir="ltr">v{version()}</span>
            <Show when={prereqs()?.vulkan_build_enabled}>
              <span class="sv-mini-tag is-blue">Vulkan GPU</span>
            </Show>
            <span class="sv-mini-tag">MIT</span>
          </div>
          <p class="sv-about-hero__desc">{props.t("about_tagline")}</p>
        </div>
      </div>

      {/* About the Project & Creator */}
      <div class="sv-hex-section">
        <span class="sv-hex-label">{props.t("about_sec_creator")}</span>
        <div class="sv-group-card">
          <div class="sv-list-row">
            <div class="sv-list-row__main">
              <div class="sv-row" style={{ gap: "8px", "flex-wrap": "wrap" }}>
                <strong>Daniel</strong>
                <span class="sv-mini-tag sv-mono" dir="ltr">@danielsolo707</span>
              </div>
              <span class="sv-muted">{props.t("about_creator_bio")}</span>
            </div>
          </div>

          <div class="sv-list-row" style={{ "flex-wrap": "wrap", gap: "8px" }}>
            <For each={LINKS}>
              {(lnk) => (
                <button
                  type="button"
                  class={`${glassClass(lnk.slot, { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => void openExternalUrl(lnk.url)}
                >
                  {props.t(lnk.key)} ↗
                </button>
              )}
            </For>
          </div>
        </div>
      </div>

      {/* Build & Runtime Snapshot */}
      <div class="sv-hex-section">
        <div class="sv-hex-section__head">
          <span class="sv-hex-label">{props.t("about_sec_build")}</span>
          <button
            type="button"
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void copySystemInfo()}
          >
            {copied() ? props.t("pc_oauth_copied") : props.t("about_copy_info")}
          </button>
        </div>
        <div class="sv-group-card">
          <div class="sv-about-kv-grid">
            <div class="sv-about-kv">
              <span class="sv-muted">{props.t("about_lbl_version")}</span>
              <strong class="sv-mono" dir="ltr">v{version()}</strong>
            </div>
            <div class="sv-about-kv">
              <span class="sv-muted">{props.t("about_lbl_gpu")}</span>
              <strong class="sv-mono" dir="ltr">
                {prereqs()?.gpu_name || workerStat()?.health?.gpu_name || "CPU"}
              </strong>
            </div>
            <div class="sv-about-kv">
              <span class="sv-muted">{props.t("about_lbl_backend")}</span>
              <strong class="sv-mono" dir="ltr">
                {prereqs()?.vulkan_build_enabled
                  ? prereqs()?.vulkan_dll_present
                    ? "Vulkan (delay-loaded · active)"
                    : "Vulkan build (CPU fallback)"
                  : "CPU"}
              </strong>
            </div>
            <div class="sv-about-kv">
              <span class="sv-muted">{props.t("about_lbl_engines")}</span>
              <strong class="sv-mono" dir="ltr">
                transcribe.cpp · llama-server · Silero VAD · WeSpeaker
              </strong>
            </div>
          </div>
        </div>
      </div>

      {/* Open-Source Acknowledgments */}
      <div class="sv-hex-section">
        <span class="sv-hex-label">{props.t("about_sec_credits")}</span>
        <div class="sv-group-card">
          <div class="sv-about-credits-grid">
            <For each={CREDITS}>
              {(c) => (
                <div class="sv-about-credit">
                  <strong>{c.name}</strong>
                  <span class="sv-muted">{c.role}</span>
                </div>
              )}
            </For>
          </div>
        </div>
      </div>

      {/* Privacy & License Footer */}
      <div class="sv-muted" style={{ "font-size": "11.5px", "padding-inline": "4px", "line-height": "1.5" }}>
        {props.t("about_footer_note")}
      </div>
    </div>
  )
}
