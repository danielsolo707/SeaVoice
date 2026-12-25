import { createSignal, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import {
  daemon,
  type HardwareInfo,
  type MemorySnapshot,
  type PipelineConfig,
  type SystemPrereqs,
  type WorkerStatus,
} from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
  pipeCfg: PipelineConfig
  onPipelineChanged?: (cfg: PipelineConfig) => void
}

export function RuntimeHardwareSection(props: Props) {
  const [prereqs, setPrereqs] = createSignal<SystemPrereqs | null>(null)
  const [hw, setHw] = createSignal<HardwareInfo | null>(null)
  const [memSnap, setMemSnap] = createSignal<MemorySnapshot | null>(null)
  const [workerStat, setWorkerStat] = createSignal<WorkerStatus | null>(null)
  const [llmStat, setLlmStat] = createSignal<{
    running: boolean
    port?: number | null
    model_id?: string | null
    ngl?: number | null
    fallback_reason?: string | null
    llama_server_found: boolean
  } | null>(null)
  const [loading, setLoading] = createSignal(true)
  const [loadError, setLoadError] = createSignal<string | null>(null)
  const [busy, setBusy] = createSignal<"verify" | "reload" | "mode" | null>(null)
  const [verifyNote, setVerifyNote] = createSignal<{ ok: boolean; text: string } | null>(null)
  const [diarInfo, setDiarInfo] = createSignal<{
    loaded?: boolean
    backend?: string
    fallback?: string | null
    ms?: number
  } | null>(null)

  const refresh = async () => {
    setLoading(true)
    setLoadError(null)
    try {
      const [pr, h, mem, ws, llm] = await Promise.all([
        daemon.systemPrereqs(),
        daemon.hardware(),
        daemon.systemMemory(),
        daemon.workerStatus(),
        daemon.llmStatus(),
      ])
      if (!pr?.ok && !h && !mem?.ok && !ws && !llm?.ok) {
        setPrereqs(null)
        setHw(null)
        setMemSnap(null)
        setWorkerStat(null)
        setLlmStat(null)
        setLoadError("Unable to reach the local daemon to inspect runtime hardware.")
        return
      }
      if (pr?.ok) setPrereqs(pr)
      if (h) setHw(h)
      if (mem?.ok) setMemSnap(mem)
      if (ws) setWorkerStat(ws)
      if (llm?.ok) setLlmStat(llm)
    } catch {
      setLoadError("Failed to query local daemon runtime status.")
    } finally {
      setLoading(false)
    }
  }

  onMount(() => {
    void refresh()
  })

  const activeMode = () => {
    const m = (props.pipeCfg.compute_device_mode || "auto").toLowerCase()
    if (m === "gpu" || m === "cpu") return m
    return "auto"
  }

  const changeMode = async (mode: "auto" | "gpu" | "cpu") => {
    if (activeMode() === mode || busy()) return
    const prev = props.pipeCfg
    setBusy("mode")
    setVerifyNote(null)
    try {
      const next: PipelineConfig = { ...prev, compute_device_mode: mode }
      const saved = await daemon.pipelineSet(next)
      if (!saved.ok || saved.data?.ok === false) {
        props.onPipelineChanged?.(prev)
        props.onToast(saved.data?.error ?? "Failed to update compute device mode")
        return
      }
      props.onPipelineChanged?.(saved.data?.config ?? next)
      // Reload ASR engine so the new backend preference takes effect immediately.
      const wr = await daemon.workerRestart()
      await refresh()
      if (!wr.ok || wr.data?.ok === false) {
        props.onToast(wr.data?.error ?? "Mode saved, but worker restart failed")
        return
      }
      const activeBackend = wr.data?.health?.backend?.toUpperCase() || mode.toUpperCase()
      props.onToast(`${props.t("rt_mode_label")}: ${activeBackend}`)
    } finally {
      setBusy(null)
    }
  }

  const runVerify = async () => {
    if (busy()) return
    setBusy("verify")
    try {
      const r = await daemon.verifyRuntime()
      await refresh()
      if (r.ok && r.data) {
        const d = r.data
        setDiarInfo({
          loaded: d.diarizer_loaded,
          backend: d.diarizer_backend,
          fallback: d.diarizer_fallback_reason,
          ms: d.diarizer_last_embed_ms,
        })
        const parts = [
          `ASR: ${(d.asr_backend || "cpu").toUpperCase()}${d.asr_is_gpu ? " (GPU)" : " (CPU)"}`,
          `VAD: ${d.vad_ready ? props.t("pre_ready") : props.t("pre_missing")}`,
          `llama-server: ${d.llama_server_ready ? props.t("rt_bundled") : props.t("pre_missing")}`,
          `Diarizer: ${d.diarizer_loaded ? (d.diarizer_backend || "cpu").toUpperCase() : d.diarizer_assets_present ? props.t("rt_bundled") : props.t("pre_missing")}`,
        ]
        setVerifyNote({
          ok: Boolean(d.vad_ready && d.llama_server_ready && d.diarizer_assets_present),
          text: parts.join(" · "),
        })
        props.onToast(parts.join(" · "))
      } else {
        setVerifyNote({ ok: false, text: "Daemon did not respond to runtime verification." })
      }
    } finally {
      setBusy(null)
    }
  }

  const reloadEngine = async () => {
    if (busy()) return
    setBusy("reload")
    try {
      const r = await daemon.workerRestart()
      await refresh()
      props.onToast(r.ok && r.data?.ok ? "Runtime reloaded cleanly" : (r.data?.error ?? "Reload failed"))
    } finally {
      setBusy(null)
    }
  }

  const vramTotalGb = () => {
    const mb = memSnap()?.vram_total_mb || workerStat()?.health?.vram_total_mb || hw()?.vram_total_mb || 0
    return mb > 0 ? mb / 1024 : 0
  }
  const vramFreeGb = () => {
    const mb = memSnap()?.vram_free_mb || workerStat()?.health?.vram_free_mb || hw()?.vram_free_mb || 0
    return mb > 0 ? mb / 1024 : 0
  }
  const vramUsedGb = () => Math.max(0, vramTotalGb() - vramFreeGb())
  const vramPct = () => (vramTotalGb() > 0 ? Math.min(100, Math.round((vramUsedGb() / vramTotalGb()) * 100)) : 0)

  const asrIsGpu = () => Boolean(workerStat()?.health?.is_gpu)
  const asrBackend = () => (workerStat()?.health?.backend || (prereqs()?.gpu_acceleration_ready ? "vulkan" : "cpu")).toUpperCase()
  const asrFallback = () => workerStat()?.health?.fallback_reason || null

  const saveDiarizePatch = async (patch: Partial<PipelineConfig>) => {
    const prev = props.pipeCfg
    const next: PipelineConfig = { ...prev, ...patch }
    props.onPipelineChanged?.(next)
    const saved = await daemon.pipelineSet(next)
    if (!saved.ok || saved.data?.ok === false) {
      props.onPipelineChanged?.(prev)
      props.onToast(saved.data?.error ?? "Failed to save speaker separation setting")
      return
    }
    props.onPipelineChanged?.(saved.data?.config ?? next)
  }

  const diarizeEnabled = () => props.pipeCfg.diarization_enabled !== false
  const diarizeSens = () => {
    const s = (props.pipeCfg.diarization_sensitivity || "balanced").toLowerCase()
    return s === "low" || s === "high" ? s : "balanced"
  }

  const llmBadgeText = () => {
    const s = llmStat()
    if (!s?.llama_server_found) return props.t("pre_missing")
    if (s.running) {
      return s.ngl && s.ngl > 0 ? `${props.t("rt_gpu_active")} (-ngl ${s.ngl})` : "CPU (-ngl 0)"
    }
    return `✓ ${props.t("rt_bundled")}`
  }

  return (
    <div class="sv-hex-section">
      <div class="sv-hex-section__head">
        <span class="sv-hex-label">{props.t("rt_sec_title")}</span>
        <Show when={!loading() && !loadError() && prereqs()}>
          <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
            {prereqs()?.gpu_acceleration_ready || asrIsGpu()
              ? props.t("pre_mode_vulkan")
              : props.t("pre_mode_cpu")}
          </span>
        </Show>
      </div>

      <Show when={loadError()}>
        <div class="sv-alert-inline" role="alert" style={{ "margin-bottom": "8px" }}>
          {loadError()}
          <button
            type="button"
            class="sv-link-btn"
            style={{ "margin-inline-start": "8px" }}
            onClick={() => void refresh()}
          >
            Retry
          </button>
        </div>
      </Show>

      <Show when={loading() && !prereqs() && !loadError()}>
        <div class="sv-group-card">
          <div class="sv-list-row">
            <span class="sv-muted">{props.t("cpick_loading")}</span>
          </div>
        </div>
      </Show>

      <Show when={(!loading() || prereqs()) && !loadError()}>
      <div class="sv-group-card">
        {/* Compute Device Selector (Auto GPU -> CPU / Force GPU / Force CPU) */}
        <div class="sv-list-row" style={{ "flex-wrap": "wrap", gap: "10px" }}>
          <div class="sv-list-row__main">
            <strong>{props.t("rt_mode_label")}</strong>
            <span class="sv-muted" style={{ "font-size": "12px" }}>
              {prereqs()?.gpu_name || hw()?.gpu_name || "Unknown hardware"}
              {vramTotalGb() > 0 ? ` · ${vramTotalGb().toFixed(1)} GB VRAM` : ""}
              {" · Hardware backend for local engines (separate from Local vs Cloud tier above)."}
            </span>
          </div>
          <div class="g-seg" role="radiogroup" aria-label={props.t("rt_mode_label")}>
            {(
              [
                ["auto", props.t("rt_mode_auto"), "mint"],
                ["gpu", props.t("rt_mode_gpu"), "blue"],
                ["cpu", props.t("rt_mode_cpu"), "amber"],
              ] as const
            ).map(([id, label, slot]) => (
              <button
                type="button"
                role="radio"
                disabled={Boolean(busy())}
                aria-checked={activeMode() === id}
                class={`g-seg__item ${glassClass(activeMode() === id ? slot : "gray", {
                  button: true,
                  ripple: true,
                })} ${activeMode() === id ? "is-sel" : ""}`}
                onClick={() => void changeMode(id)}
              >
                {label}
              </button>
            ))}
          </div>
        </div>

        {/* Bundled Engine Matrix */}
        <div class="sv-list-row">
          <div class="sv-list-row__main">
            <div class="sv-row" style={{ gap: "7px" }}>
              <strong>{props.t("rt_asr_row_title")}</strong>
              <span class={`sv-mini-tag ${asrIsGpu() ? "is-green" : "is-amber"}`}>
                {asrIsGpu() ? `✓ ${asrBackend()} GPU` : asrFallback() ? props.t("rt_cpu_fallback") : asrBackend()}
              </span>
            </div>
            <span class="sv-muted" style={{ "font-size": "12px" }}>
              {asrFallback() || workerStat()?.health?.gpu_name || "transcribe.cpp"}
            </span>
          </div>
        </div>

        <div class="sv-list-row">
          <div class="sv-list-row__main">
            <div class="sv-row" style={{ gap: "7px" }}>
              <strong>{props.t("pre_llama_title")}</strong>
              <span class={`sv-mini-tag ${llmStat()?.llama_server_found ? "is-green" : "is-amber"}`}>
                {llmBadgeText()}
              </span>
            </div>
            <span class="sv-muted" style={{ "font-size": "12px" }}>
              {llmStat()?.fallback_reason || props.t("rt_llama_bundled_desc")}
            </span>
          </div>
        </div>

        <div class="sv-list-row">
          <div class="sv-list-row__main">
            <div class="sv-row" style={{ gap: "7px" }}>
              <strong>{props.t("pre_vad_title")}</strong>
              <span class={`sv-mini-tag ${prereqs()?.vad_installed ? "is-green" : "is-amber"}`}>
                {prereqs()?.vad_installed ? `✓ ${props.t("rt_bundled")}` : props.t("pre_missing")}
              </span>
            </div>
            <span class="sv-muted" style={{ "font-size": "12px" }}>
              {props.t("rt_vad_bundled_desc")}
            </span>
          </div>
        </div>

        {/* Bundled Per-Session Speaker Diarizer (WeSpeaker ResNet34-LM) */}
        <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "10px" }}>
          <div class="sv-row sv-space" style={{ gap: "10px", "flex-wrap": "nowrap" }}>
            <div class="sv-list-row__main">
              <div class="sv-row" style={{ gap: "7px", "flex-wrap": "wrap" }}>
                <strong>{props.t("rt_diarize_title")}</strong>
                <span class={`sv-mini-tag ${prereqs()?.diarizer_installed ? "is-green" : "is-amber"}`}>
                  {prereqs()?.diarizer_installed
                    ? `✓ ${diarInfo()?.loaded ? (diarInfo()?.backend || "cpu").toUpperCase() : props.t("rt_bundled")}`
                    : props.t("pre_missing")}
                </span>
              </div>
              <span class="sv-muted" style={{ "font-size": "12px" }}>
                {diarInfo()?.fallback || props.t("rt_diarize_desc")}
              </span>
            </div>
            <button
              type="button"
              role="switch"
              aria-checked={diarizeEnabled()}
              aria-label={props.t("rt_diarize_title")}
              class={`${glassClass(diarizeEnabled() ? "mint" : "gray", { button: true, ripple: true })} g-switch ${diarizeEnabled() ? "is-on" : ""}`}
              onClick={() => void saveDiarizePatch({ diarization_enabled: !diarizeEnabled() })}
            >
              <span class="g-switch__thumb" />
            </button>
          </div>
          <Show when={diarizeEnabled()}>
            <div class="g-seg" role="radiogroup" aria-label={props.t("rt_sens_label")}>
              {(
                [
                  ["low", props.t("rt_sens_low")],
                  ["balanced", props.t("rt_sens_balanced")],
                  ["high", props.t("rt_sens_high")],
                ] as const
              ).map(([id, label]) => (
                <button
                  type="button"
                  role="radio"
                  aria-checked={diarizeSens() === id}
                  class={`g-seg__item ${glassClass(diarizeSens() === id ? "teal" : "gray", { button: true, ripple: true })} ${diarizeSens() === id ? "is-sel" : ""}`}
                  onClick={() => void saveDiarizePatch({ diarization_sensitivity: id })}
                >
                  {label}
                </button>
              ))}
            </div>
          </Show>
        </div>

        {/* Warning when a developer build lacks bundled runtimes or Vulkan build feature */}
        <Show when={prereqs()?.warning_message}>
          {(warn) => (
            <div class="sv-list-row">
              <div class="sv-list-row__main">
                <span class="sv-muted" style={{ "font-size": "12px" }}>
                  {warn()}
                </span>
              </div>
            </div>
          )}
        </Show>

        {/* Memory Meter + Actions */}
        <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "8px" }}>
          <div class="sv-row sv-space" style={{ "flex-wrap": "wrap", gap: "8px" }}>
            <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11.5px" }}>
              <Show when={vramTotalGb() > 0}>
                <>VRAM {vramUsedGb().toFixed(1)} / {vramTotalGb().toFixed(1)} GB ({vramPct()}%) · </>
              </Show>
              <Show when={memSnap()} fallback={<>RAM —</>}>
                {(m) => <>RAM {Math.round(m().combined_rss_mb)} MB</>}
              </Show>
            </span>
            <div class="sv-row" style={{ gap: "6px" }}>
              <button
                type="button"
                disabled={Boolean(busy())}
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void runVerify()}
              >
                {busy() === "verify" ? props.t("rt_verifying") : props.t("rt_verify")}
              </button>
              <button
                type="button"
                disabled={Boolean(busy())}
                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void reloadEngine()}
              >
                {busy() === "reload" ? props.t("loc_reloading") : props.t("sys_worker_restart")}
              </button>
            </div>
          </div>

          <Show when={vramTotalGb() > 0}>
            <div class="sv-meter sv-meter--slim">
              <div class="sv-meter__fill" style={{ width: `${vramPct()}%` }} />
            </div>
          </Show>

          <Show when={verifyNote()}>
            {(note) => (
              <span
                role={note().ok ? "status" : "alert"}
                class="sv-muted sv-mono"
                style={{
                  "font-size": "11.5px",
                  color: note().ok ? "var(--sg-green-i)" : "var(--sg-amber-i)",
                }}
              >
                {note().text}
              </span>
            )}
          </Show>
        </div>
      </div>
      </Show>
    </div>
  )
}
