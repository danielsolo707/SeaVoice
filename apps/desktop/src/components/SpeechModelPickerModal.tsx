import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon, daemonEventSourceUrl, type DownloadProgress, type FoundModel, type VerifiedAsrModel } from "../lib/daemon.js"
import { GlassSelect } from "./GlassSelect.js"

interface Props {
  t: (k: string) => string
  open: boolean
  initialLang?: string
  initialView?: "compare" | "all"
  loadedModels: string[]
  activeModelId: string
  onClose: () => void
  onChanged: () => void
  onToast: (msg: string) => void
}

const LANG_CHOICES = [
  { code: "auto", label: "Auto / Multilingual" },
  { code: "en", label: "English" },
  { code: "zh", label: "Chinese (中文)" },
  { code: "ja", label: "Japanese (日本語)" },
  { code: "ko", label: "Korean (한국어)" },
  { code: "fa", label: "Persian (فارسی)" },
  { code: "ar", label: "Arabic (العربية)" },
  { code: "de", label: "German (Deutsch)" },
  { code: "fr", label: "French (Français)" },
  { code: "es", label: "Spanish (Español)" },
  { code: "ru", label: "Russian (Русский)" },
  { code: "no", label: "Norwegian (Norsk)" },
  { code: "sv", label: "Swedish (Svenska)" },
  { code: "he", label: "Hebrew (עברית)" },
] as const

function fmtSize(bytes: number): string {
  if (!bytes || bytes <= 0) return "0 MB"
  const gb = bytes / (1024 * 1024 * 1024)
  if (gb >= 1) return `${gb.toFixed(2)} GB`
  return `${Math.round(bytes / (1024 * 1024))} MB`
}

export function SpeechModelPickerModal(props: Props) {
  const [models, setModels] = createSignal<VerifiedAsrModel[]>([])
  const [topChoiceMeta, setTopChoiceMeta] = createSignal<Array<{ id: string; kind: string }>>([])
  const [foundModels, setFoundModels] = createSignal<FoundModel[]>([])
  const [loadingList, setLoadingList] = createSignal(true)
  const [importingFile, setImportingFile] = createSignal(false)
  const [view, setView] = createSignal<"compare" | "all">(props.initialView ?? "compare")
  const [lang, setLang] = createSignal(props.initialLang || "auto")
  const [busyId, setBusyId] = createSignal<string | null>(null)
  const [confirmOp, setConfirmOp] = createSignal<string | null>(null)
  const [errorMsg, setErrorMsg] = createSignal<string | null>(null)
  const [dlProgress, setDlProgress] = createSignal<Record<string, DownloadProgress>>({})

  let refreshSeq = 0
  const refresh = async (targetLang = lang()) => {
    const seq = ++refreshSeq
    setLoadingList(true)
    setErrorMsg(null)
    if (targetLang !== lang()) {
      setModels([])
      setTopChoiceMeta([])
    }
    const [res, foundRes] = await Promise.all([
      daemon.modelsVerify(targetLang),
      daemon.modelsFound(),
    ])
    if (seq !== refreshSeq) return
    if (res?.ok) {
      setModels(res.models)
      setTopChoiceMeta(res.top_choices ?? [])
    }
    if (foundRes?.ok) {
      setFoundModels(foundRes.found)
    }
    setLoadingList(false)
  }

  onMount(() => {
    if (props.initialView) setView(props.initialView)
    void refresh()
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault()
        e.stopImmediatePropagation()
        props.onClose()
      }
    }
    window.addEventListener("keydown", onKey, true)

    let es: EventSource | null = null
    let disposed = false
    void daemonEventSourceUrl("/api/models/progress")
      .then((url) => {
        if (!url || disposed) return
        es = new EventSource(url)
        es.onmessage = (ev) => {
          let prog: DownloadProgress
          try {
            prog = JSON.parse(ev.data) as DownloadProgress
          } catch {
            return
          }
          // Ignore system prerequisite events so they never pollute ASR picker errors.
          if (
            prog.model_id === "vulkan-sdk" ||
            prog.model_id === "silero-vad" ||
            prog.model_id === "llama-server"
          ) {
            return
          }
          setDlProgress((prev) => ({ ...prev, [prog.model_id]: prog }))
          if (prog.stage === "installed") {
            props.onToast(prog.message || `${prog.model_id} downloaded & verified!`)
            void refresh()
            props.onChanged()
          } else if (prog.stage === "cancelled") {
            void refresh()
          } else if (prog.stage === "error") {
            setErrorMsg(prog.message || `Download failed for ${prog.model_id}`)
            void refresh()
          }
        }
      })
      .catch(() => {
        /* daemon optional */
      })

    onCleanup(() => {
      disposed = true
      window.removeEventListener("keydown", onKey, true)
      es?.close()
    })
  })

  // Use Hex's exact backend `choices_for_language` ranking when available
  const topThree = createMemo(() => {
    const all = models()
    if (all.length <= 3) return all.map((m, i) => ({ model: m, kind: i === 0 ? "recommended" : "alt" }))
    const ranked = topChoiceMeta()
    if (ranked.length > 0) {
      const picked = ranked
        .map((c) => {
          const found = all.find((m) => m.id === c.id)
          return found ? { model: found, kind: c.kind } : null
        })
        .filter((x): x is { model: VerifiedAsrModel; kind: string } => x !== null)
      if (picked.length > 0) return picked.slice(0, 3)
    }
    const curLang = lang()
    const scored = [...all].sort((a, b) => {
      const aRec = a.recommended_for.includes(curLang) ? 20 : 0
      const bRec = b.recommended_for.includes(curLang) ? 20 : 0
      const aVer = a.status === "verified" ? 5 : 0
      const bVer = b.status === "verified" ? 5 : 0
      return bRec + bVer - (aRec + aVer)
    })
    return scored.slice(0, 3).map((m, i) => ({ model: m, kind: i === 0 ? "recommended" : "alt" }))
  })

  const localModels = createMemo(() => models().filter((m) => m.status === "verified" || m.status === "incomplete"))
  const remoteModels = createMemo(() => models().filter((m) => m.status === "missing"))
  const extraFoundHf = createMemo(() =>
    foundModels().filter((fm) => !fm.catalog_id || !models().some((m) => m.id === fm.catalog_id && m.status === "verified")),
  )

  const handleAddModelFile = async () => {
    setErrorMsg(null)
    setImportingFile(true)
    try {
      const res = await daemon.modelsAddFile()
      if (res.ok && res.data?.ok) {
        if (res.data.cancelled) return
        props.onToast(`Imported ${res.data.model?.name ?? "GGUF model"}!`)
        await refresh()
        props.onChanged()
      } else {
        setErrorMsg(res.data?.error ?? "Could not import model file")
      }
    } finally {
      setImportingFile(false)
    }
  }

  const isLoaded = (id: string) => props.loadedModels.some((x) => x.includes(id))

  const handleLoad = async (m: VerifiedAsrModel) => {
    setErrorMsg(null)
    setBusyId(`load:${m.id}`)
    try {
      props.onToast(`Loading ${m.name} in native Rust engine...`)
      const res = await daemon.asrLoad(m.id)
      if (res.ok && res.data?.ok) {
        props.onToast(`${m.name} is now active (transcribe.cpp)`)
        props.onChanged()
        await refresh()
      } else {
        setErrorMsg(res.data?.error ?? `Failed to load ${m.name}`)
      }
    } finally {
      setBusyId(null)
    }
  }

  const handleUnload = async (m: VerifiedAsrModel) => {
    setErrorMsg(null)
    setBusyId(`unload:${m.id}`)
    try {
      const res = await daemon.asrUnload(m.id)
      if (res.ok && res.data?.ok !== false) {
        props.onToast(`Unloaded ${m.name} — memory freed`)
        props.onChanged()
      } else {
        setErrorMsg(res.data?.error ?? `Failed to unload ${m.name}`)
      }
    } finally {
      setBusyId(null)
    }
  }

  const handleStartDownload = async (m: VerifiedAsrModel) => {
    setErrorMsg(null)
    setDlProgress((prev) => ({
      ...prev,
      [m.id]: {
        model_id: m.id,
        stage: "downloading",
        bytes_done: 0,
        bytes_total: m.expected_bytes,
        percent: 0,
        message: `Connecting to mirror for ${m.name}...`,
      },
    }))
    const res = await daemon.modelsRepair(m.id, "download")
    if (!res.ok || !res.data?.ok) {
      const err = res.data?.error ?? `Could not start download for ${m.name}`
      setErrorMsg(err)
      setDlProgress((prev) => ({
        ...prev,
        [m.id]: {
          model_id: m.id,
          stage: "error",
          bytes_done: 0,
          bytes_total: m.expected_bytes,
          percent: 0,
          message: err,
        },
      }))
    }
  }

  const handleCancelDownload = async (m: VerifiedAsrModel) => {
    const res = await daemon.modelCancel(m.id)
    if (!res?.ok) {
      setErrorMsg(`Failed to cancel ${m.name} download`)
      return
    }
    setDlProgress((prev) => {
      const next = { ...prev }
      delete next[m.id]
      return next
    })
    props.onToast(`Cancelled ${m.name} download`)
    void refresh()
  }

  const handleCleanBroken = async (m: VerifiedAsrModel) => {
    setErrorMsg(null)
    setBusyId(`clean:${m.id}`)
    try {
      const res = await daemon.modelsRepair(m.id, "clean")
      if (res.ok && res.data?.ok) {
        const freed = fmtSize(res.data.freed_bytes ?? 0)
        props.onToast(`Cleaned ${res.data.removed ?? 0} broken file(s) (${freed} freed)`)
        setDlProgress((prev) => {
          const next = { ...prev }
          delete next[m.id]
          return next
        })
        await refresh()
        props.onChanged()
      } else {
        setErrorMsg(res.data?.error ?? `Clean failed for ${m.name}`)
      }
    } finally {
      setBusyId(null)
    }
  }

  const handleDeleteModel = async (m: VerifiedAsrModel) => {
    setErrorMsg(null)
    setBusyId(`delete:${m.id}`)
    try {
      const res = m.is_custom
        ? await daemon.modelsDeleteCustom(m.id).then((d) => ({ ok: Boolean(d?.ok), data: d }))
        : await daemon.modelsRepair(m.id, "delete")
      if (res.ok && res.data?.ok) {
        props.onToast(`Deleted ${m.name} (${fmtSize(res.data.freed_bytes ?? 0)} freed)`)
        await refresh()
        props.onChanged()
      } else {
        setErrorMsg(res.data?.error ?? `Delete failed for ${m.name}`)
      }
    } finally {
      setBusyId(null)
    }
  }

  const renderIntegrityPill = (m: VerifiedAsrModel) => {
    const prog = dlProgress()[m.id]
    if (prog?.stage === "downloading" || prog?.stage === "verifying") {
      return (
        <span class="sv-mini-tag is-amber">
          {prog.stage === "verifying" ? props.t("sp_verifying_sha") : `${props.t("sp_downloading")} · ${Math.round(prog.percent)}%`}
        </span>
      )
    }
    if (m.status === "verified") {
      if (m.source === "hex_shared") {
        return <span class="sv-mini-tag is-green">✓ {props.t("sp_shared_hex")} · {fmtSize(m.size_bytes_on_disk)}</span>
      }
      if (m.is_custom) {
        return <span class="sv-mini-tag is-green">✓ {props.t("sp_custom_gguf")} · {fmtSize(m.size_bytes_on_disk)}</span>
      }
      return <span class="sv-mini-tag is-green">✓ SHA-256 · {fmtSize(m.size_bytes_on_disk)}</span>
    }
    if (m.status === "incomplete") {
      return <span class="sv-mini-tag is-coral">⚠ {props.t("sp_partial")} · {fmtSize(m.size_bytes_on_disk)}</span>
    }
    return <span class="sv-mini-tag">↓ {fmtSize(m.expected_bytes)}</span>
  }

  const renderActionButtons = (m: VerifiedAsrModel, showDelete = false) => {
    const prog = dlProgress()[m.id]
    const isDownloading = prog?.stage === "downloading" || prog?.stage === "verifying"
    const isFailed = prog?.stage === "error"
    const loaded = isLoaded(m.id)
    const busy = busyId() !== null

    if (isDownloading) {
      return (
        <div class="sv-dl-inline">
          <div class="sv-dl-inline__meta">
            <span class="sv-mono">{Math.round(prog!.percent)}%</span>
            <span class="sv-muted sv-mono">
              {fmtSize(prog!.bytes_done)} / {fmtSize(prog!.bytes_total || m.expected_bytes)}
            </span>
          </div>
          <div class="sv-meter sv-meter--slim">
            <div class="sv-meter__fill" style={{ width: `${Math.max(3, prog!.percent)}%` }} />
          </div>
          <div class="sv-row sv-space" style={{ gap: "6px" }}>
            <span class="sv-muted sv-dl-inline__msg" title={prog!.message}>
              {prog!.message}
            </span>
            <button
              type="button"
              class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={() => void handleCancelDownload(m)}
            >
              {props.t("hub_cancel")}
            </button>
          </div>
        </div>
      )
    }

    if (loaded) {
      return (
        <div class="sv-compare-btn-pair">
          <span class="sv-in-use">
            <span class="sv-status-dot is-live" />
            {props.t("loc_in_use")}
          </span>
          <button
            type="button"
            disabled={busy}
            class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void handleUnload(m)}
          >
            {busyId() === `unload:${m.id}` ? "..." : props.t("loc_unload")}
          </button>
        </div>
      )
    }

    if (m.status === "verified") {
      return (
        <div class="sv-compare-btn-pair">
          <button
            type="button"
            disabled={busy}
            class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void handleLoad(m)}
          >
            {busyId() === `load:${m.id}` ? props.t("loc_loading") : props.t("loc_use")}
          </button>
          <Show when={showDelete && m.source !== "hex_shared"}>
            <Show
              when={confirmOp() === `delete:${m.id}`}
              fallback={
                <button
                  type="button"
                  disabled={busy}
                  class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => setConfirmOp(`delete:${m.id}`)}
                >
                  {props.t("sp_delete")}
                </button>
              }
            >
              <button
                type="button"
                disabled={busy}
                class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => {
                  setConfirmOp(null)
                  void handleDeleteModel(m)
                }}
              >
                {busyId() === `delete:${m.id}` ? "..." : "Confirm Delete"}
              </button>
              <button
                type="button"
                class="sv-link-btn"
                onClick={() => setConfirmOp(null)}
              >
                {props.t("hub_cancel")}
              </button>
            </Show>
          </Show>
        </div>
      )
    }

    if (isFailed) {
      return (
        <div class="sv-compare-btn-pair">
          <button
            type="button"
            disabled={busy}
            class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void handleStartDownload(m)}
          >
            {props.t("sp_retry_dl")}
          </button>
          <Show when={m.status === "incomplete"}>
            <Show
              when={confirmOp() === `clean:${m.id}`}
              fallback={
                <button
                  type="button"
                  disabled={busy}
                  class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => setConfirmOp(`clean:${m.id}`)}
                >
                  {props.t("sp_clean")}
                </button>
              }
            >
              <button
                type="button"
                disabled={busy}
                class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => {
                  setConfirmOp(null)
                  void handleCleanBroken(m)
                }}
              >
                Confirm Clean
              </button>
              <button
                type="button"
                class="sv-link-btn"
                onClick={() => setConfirmOp(null)}
              >
                {props.t("hub_cancel")}
              </button>
            </Show>
          </Show>
        </div>
      )
    }

    if (m.status === "incomplete") {
      return (
        <div class="sv-compare-btn-pair">
          <Show
            when={confirmOp() === `clean:${m.id}`}
            fallback={
              <button
                type="button"
                disabled={busy}
                class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => setConfirmOp(`clean:${m.id}`)}
              >
                {busyId() === `clean:${m.id}` ? "..." : props.t("sp_clean")}
              </button>
            }
          >
            <button
              type="button"
              disabled={busy}
              class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={() => {
                setConfirmOp(null)
                void handleCleanBroken(m)
              }}
            >
              Confirm Clean
            </button>
            <button
              type="button"
              class="sv-link-btn"
              onClick={() => setConfirmOp(null)}
            >
              {props.t("hub_cancel")}
            </button>
          </Show>
          <button
            type="button"
            disabled={busy}
            class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void handleStartDownload(m)}
          >
            {props.t("sp_resume")}
          </button>
        </div>
      )
    }

    return (
      <button
        type="button"
        disabled={busy}
        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
        onClick={() => void handleStartDownload(m)}
      >
        {props.t("hub_download")} {fmtSize(m.expected_bytes)}
      </button>
    )
  }

  return (
    <Show when={props.open}>
      <Portal>
      <div
        class="sv-modal-backdrop sv-modal-backdrop--nested"
        role="dialog"
        aria-modal="true"
        aria-label={props.t("sp_title_aria")}
        onClick={(e) => {
          if (e.target === e.currentTarget) props.onClose()
        }}
      >
        <div class={`${glassClass("white", { still: true })} sv-picker-modal`}>
          {/* Modal Header */}
          <header class="sv-settings-head">
            <div class="sv-row" style={{ gap: "10px" }}>
              <Show when={view() === "all"}>
                <button
                  type="button"
                  class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => setView("compare")}
                >
                  {props.t("sp_compare_back")}
                </button>
              </Show>
              <h2 class="sv-settings-head__title" style={{ "font-size": "17px" }}>
                {view() === "compare" ? props.t("sp_title_compare") : props.t("sp_title_all")}
              </h2>
              <Show when={view() === "compare"}>
                <GlassSelect
                  ariaLabel={props.t("sp_title_compare")}
                  size="sm"
                  minMenuWidth={220}
                  searchable
                  searchPlaceholder={props.t("live_search_options")}
                  emptyLabel={props.t("live_no_options")}
                  value={lang()}
                  options={LANG_CHOICES.map((c) => ({ value: c.code, label: c.label }))}
                  onChange={(next) => {
                    setLang(next)
                    void refresh(next)
                  }}
                />
              </Show>
            </div>
            <div class="sv-row" style={{ gap: "8px" }}>
              <Show when={view() === "all"}>
                <button
                  type="button"
                  disabled={importingFile()}
                  class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => void handleAddModelFile()}
                >
                  {importingFile() ? props.t("sp_importing") : props.t("sp_add_file")}
                </button>
              </Show>
              <button
                type="button"
                class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void refresh()}
              >
                {loadingList() ? props.t("sp_verifying") : props.t("sp_verify")}
              </button>
              <button type="button" class="g-dialog__close" aria-label={props.t("live_close")} onClick={props.onClose}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                  <path d="M18 6 6 18M6 6l12 12" />
                </svg>
              </button>
            </div>
          </header>

          <Show when={errorMsg()}>
            {(err) => (
              <div role="alert" class={`${glassClass("coral", { still: true })} sv-inline-error`}>
                <div class="sv-inline-error__body">
                  <strong>{props.t("sp_notice_title")}</strong>
                  <p class="sv-muted" style={{ margin: "3px 0 0", "word-break": "break-word" }}>
                    {err()}
                  </p>
                </div>
                <button type="button" class="sv-banner-close" aria-label={props.t("live_close")} onClick={() => setErrorMsg(null)}>
                  ×
                </button>
              </div>
            )}
          </Show>

          {/* VIEW 1: HEX-STYLE 3-COLUMN COMPARISON MATRIX (CLEAN — NO EXTRA LIST BELOW!) */}
          <Show when={view() === "compare"}>
            <div class="sv-compare-wrap">
              <div class="sv-compare-grid">
                <div class="sv-compare-labels">
                  <div class="sv-compare-head-spacer" />
                  <div class="sv-compare-cell sv-compare-label">{props.t("sp_lbl_wait")}</div>
                  <div class="sv-compare-cell sv-compare-label">{props.t("sp_lbl_wer")}</div>
                  <div class="sv-compare-cell sv-compare-label">{props.t("sp_lbl_langs")}</div>
                  <div class="sv-compare-cell sv-compare-label">{props.t("sp_lbl_vocab")}</div>
                  <div class="sv-compare-cell sv-compare-label">{props.t("sp_lbl_size")}</div>
                  <div class="sv-compare-cell sv-compare-label">{props.t("sp_lbl_integrity")}</div>
                  <div class="sv-compare-foot-spacer" />
                </div>

                <For each={topThree()}>
                  {(entry, idx) => {
                    const m = () => entry.model
                    const isBest = () => entry.kind === "recommended" || idx() === 0
                    const kicker = () => {
                      if (entry.kind === "recommended") return props.t("sp_kicker_rec")
                      if (entry.kind === "vocabulary") return props.t("sp_kicker_vocab")
                      if (entry.kind === "fastest") return props.t("sp_kicker_fast")
                      if (entry.kind === "most_accurate") return props.t("sp_kicker_acc")
                      return m().supports_vocabulary ? props.t("sp_kicker_vocab") : props.t("sp_kicker_gguf")
                    }
                    return (
                      <div class={`sv-compare-col ${isBest() ? "is-recommended" : ""}`}>
                        <div class="sv-compare-col__head">
                          <span class={`sv-compare-kicker ${isBest() ? "is-accent" : ""}`}>
                            {kicker()}
                          </span>
                          <strong class="sv-compare-name" dir="ltr">{m().name}</strong>
                          <p class="sv-muted sv-compare-desc">{m().description}</p>
                        </div>

                        <div class="sv-compare-cell">
                          <strong>{m().wait_label}</strong>
                        </div>
                        <div class="sv-compare-cell">{m().accuracy_label}</div>
                        <div class="sv-compare-cell">{m().languages_label}</div>
                        <div class="sv-compare-cell">{m().supports_vocabulary ? props.t("sp_yes") : "—"}</div>
                        <div class="sv-compare-cell sv-mono" dir="ltr">{fmtSize(m().expected_bytes)}</div>
                        <div class="sv-compare-cell">{renderIntegrityPill(m())}</div>

                        <div class="sv-compare-col__foot">{renderActionButtons(m(), false)}</div>
                      </div>
                    )
                  }}
                </For>
              </div>

              <button
                type="button"
                class="sv-more-models-btn"
                onClick={() => setView("all")}
              >
                <span>
                  {models().length > 3 ? `${models().length - 3} ${props.t("sp_more_models")}` : props.t("sp_all_models_btn")}
                </span>
                <span class="sv-chevron">›</span>
              </button>
            </div>
          </Show>

          {/* VIEW 2: ALL SPEECH MODELS (ONLY SHOWN WHEN CLICKING "All speech models") */}
          <Show when={view() === "all"}>
            <div class="sv-picker-list">
              <Show when={localModels().length > 0}>
                <div class="sv-hex-section">
                  <span class="sv-hex-label">{props.t("sp_found_local")} ({localModels().length})</span>
                  <div class="sv-group-card">
                    <For each={localModels()}>
                      {(m) => (
                        <div class="sv-list-row">
                          <div class="sv-list-row__main">
                            <div class="sv-row" style={{ gap: "7px" }}>
                              <strong>{m.name}</strong>
                              {renderIntegrityPill(m)}
                            </div>
                            <span class="sv-muted">{m.description}</span>
                            <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                              {m.languages_label} · ~{m.vram_gb.toFixed(1)} GB VRAM · {m.hf_repo}
                            </span>
                            <Show when={m.issues.length > 0}>
                              <span class="sv-diag-warn-text">{m.issues.join(" · ")}</span>
                            </Show>
                          </div>
                          <div class="sv-list-row__action">{renderActionButtons(m, true)}</div>
                        </div>
                      )}
                    </For>
                  </div>
                </div>
              </Show>

              <Show when={extraFoundHf().length > 0}>
                <div class="sv-hex-section">
                  <span class="sv-hex-label">{props.t("sp_found_hf")} ({extraFoundHf().length})</span>
                  <div class="sv-group-card">
                    <For each={extraFoundHf()}>
                      {(fm) => (
                        <div class="sv-list-row">
                          <div class="sv-list-row__main">
                            <div class="sv-row" style={{ gap: "7px" }}>
                              <strong>{fm.name}</strong>
                              <span class="sv-mini-tag">{fm.compression} · {fmtSize(fm.bytes)}</span>
                            </div>
                            <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                              {fm.repository} · {fm.file_name} · {fm.architecture}
                            </span>
                          </div>
                          <div class="sv-list-row__action">
                            <button
                              type="button"
                              disabled={importingFile()}
                              class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                              onClick={async () => {
                                setImportingFile(true)
                                const res = await daemon.modelsAddFile(fm.path)
                                setImportingFile(false)
                                if (res.ok && res.data?.ok) {
                                  props.onToast(`Imported ${fm.name}!`)
                                  await refresh()
                                  props.onChanged()
                                } else {
                                  setErrorMsg(res.data?.error ?? `Failed to import ${fm.name}`)
                                }
                              }}
                            >
                              {props.t("sp_import")}
                            </button>
                          </div>
                        </div>
                      )}
                    </For>
                  </div>
                </div>
              </Show>

              <Show when={remoteModels().length > 0}>
                <div class="sv-hex-section">
                  <span class="sv-hex-label">{props.t("sp_available_dl")} ({remoteModels().length})</span>
                  <div class="sv-group-card">
                    <For each={remoteModels()}>
                      {(m) => (
                        <div class="sv-list-row">
                          <div class="sv-list-row__main">
                            <div class="sv-row" style={{ gap: "7px" }}>
                              <strong>{m.name}</strong>
                              {renderIntegrityPill(m)}
                            </div>
                            <span class="sv-muted">{m.description}</span>
                            <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                              {m.languages_label} · {m.accuracy_label} · {m.license} · {m.hf_repo}
                            </span>
                          </div>
                          <div class="sv-list-row__action">{renderActionButtons(m, false)}</div>
                        </div>
                      )}
                    </For>
                  </div>
                </div>
              </Show>
            </div>
          </Show>
        </div>
      </div>
      </Portal>
    </Show>
  )
}
