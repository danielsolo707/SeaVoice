import { createMemo, createSignal, For, onCleanup, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import {
  daemon,
  subscribeDaemonEvent,
  type DownloadProgress,
  type ModelManagerItem,
  type ModelManagerResponse,
  type PipelineConfig,
} from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
  onPipelineChanged?: (cfg: PipelineConfig) => void
  onActiveDownloadsChange?: (count: number) => void
}

type FilterTab = "all" | "installed" | "translation" | "asr" | "available" | "incomplete"

function formatBytes(bytes?: number | null): string {
  if (!bytes || bytes <= 0) return "0 MB"
  const gb = bytes / (1024 * 1024 * 1024)
  if (gb >= 1) return `${gb.toFixed(2)} GB`
  return `${Math.max(1, Math.round(bytes / (1024 * 1024)))} MB`
}

export function ModelDownloadManager(props: Props) {
  const [data, setData] = createSignal<ModelManagerResponse | null>(null)
  const [loading, setLoading] = createSignal(true)
  const [filterTab, setFilterTab] = createSignal<FilterTab>("all")
  const [searchQuery, setSearchQuery] = createSignal("")
  const [busyKey, setBusyKey] = createSignal<string | null>(null)
  const [confirmDeleteId, setConfirmDeleteId] = createSignal<string | null>(null)
  const [progressMap, setProgressMap] = createSignal<Record<string, DownloadProgress>>({})
  const [inlineErr, setInlineErr] = createSignal<string | null>(null)

  // Custom URL download drawer (ComfyUI-style "Install via URL")
  const [urlOpen, setUrlOpen] = createSignal(false)
  const [customUrl, setCustomUrl] = createSignal("")
  const [customName, setCustomName] = createSignal("")
  const [customCat, setCustomCat] = createSignal<"translation" | "asr">("translation")
  const [urlBusy, setUrlBusy] = createSignal(false)

  const refresh = async (silent = false) => {
    if (!silent) setLoading(true)
    try {
      const res = await daemon.modelsManager()
      if (res?.ok) {
        setData(res)
        setInlineErr(null)
        const activeCount = Object.values(progressMap()).filter(
          (p) => p.stage === "downloading" || p.stage === "verifying",
        ).length
        props.onActiveDownloadsChange?.(Math.max(activeCount, res.active_downloads.length))
      } else {
        setInlineErr(props.t("dm_daemon_offline"))
      }
    } finally {
      if (!silent) setLoading(false)
    }
  }

  onMount(() => {
    let disposed = false
    void refresh(false)

    const offProg = subscribeDaemonEvent("progress", (raw) => {
      if (disposed) return
      let prog: DownloadProgress
      try {
        prog = JSON.parse(raw) as DownloadProgress
      } catch {
        return
      }
      if (prog.model_id === "vulkan-sdk" || prog.model_id === "silero-vad") return
      setProgressMap((prev) => {
        const next = { ...prev, [prog.model_id]: prog }
        const active = Object.values(next).filter(
          (p) => p.stage === "downloading" || p.stage === "verifying",
        ).length
        props.onActiveDownloadsChange?.(active)
        return next
      })
      if (prog.stage === "installed" || prog.stage === "downloaded") {
        props.onToast(`${prog.model_id} — ${props.t("dm_installed_toast")}`)
        void refresh(true)
      } else if (prog.stage === "cancelled" || prog.stage === "error") {
        void refresh(true)
      }
    })

    onCleanup(() => {
      disposed = true
      offProg()
    })
  })

  const activeTransfers = createMemo(() =>
    Object.values(progressMap()).filter(
      (p) => p.stage === "downloading" || p.stage === "verifying" || p.stage === "error" || p.stage === "cancelled",
    ),
  )

  const liveDownloadingCount = createMemo(
    () =>
      Object.values(progressMap()).filter(
        (p) => p.stage === "downloading" || p.stage === "verifying",
      ).length,
  )

  const items = createMemo(() => {
    const raw = data()?.items ?? []
    const progs = progressMap()
    return raw.map((item) => {
      const p = progs[item.id]
      if (p && (p.stage === "downloading" || p.stage === "verifying")) {
        return { ...item, status: "downloading" as const }
      }
      return item
    })
  })

  const counts = createMemo(() => {
    const list = items()
    return {
      all: list.length,
      installed: list.filter((i) => i.status === "installed").length,
      translation: list.filter((i) => i.category === "translation").length,
      asr: list.filter((i) => i.category === "asr").length,
      available: list.filter((i) => i.status === "available").length,
      incomplete: list.filter((i) => i.status === "incomplete").length,
    }
  })

  const filteredItems = createMemo(() => {
    const tab = filterTab()
    const q = searchQuery().trim().toLowerCase()
    const statusRank = (it: ModelManagerItem) => {
      if (it.loaded) return 0
      if (it.status === "downloading") return 1
      if (it.status === "installed") return 2
      if (it.status === "incomplete") return 3
      return 4
    }
    return items()
      .filter((it) => {
        if (tab === "installed" && it.status !== "installed") return false
        if (tab === "translation" && it.category !== "translation") return false
        if (tab === "asr" && it.category !== "asr") return false
        if (tab === "available" && it.status !== "available") return false
        if (tab === "incomplete" && it.status !== "incomplete") return false
        if (!q) return true
        return (
          it.name.toLowerCase().includes(q) ||
          it.id.toLowerCase().includes(q) ||
          it.description.toLowerCase().includes(q) ||
          it.quant.toLowerCase().includes(q) ||
          it.runtime.toLowerCase().includes(q) ||
          it.languages_label.toLowerCase().includes(q)
        )
      })
      .sort((a, b) => statusRank(a) - statusRank(b) || a.category.localeCompare(b.category) || a.name.localeCompare(b.name))
  })

  const startDownload = async (item: ModelManagerItem) => {
    setInlineErr(null)
    setBusyKey(`dl:${item.id}`)
    try {
      const r =
        item.category === "asr"
          ? await daemon.modelsRepair(item.id, "download")
          : await daemon.modelDownload(item.id)
      if (r.ok && r.data?.ok !== false) {
        props.onToast(`${props.t("dm_started_dl")}: ${item.name}`)
        setProgressMap((prev) => ({
          ...prev,
          [item.id]: {
            model_id: item.id,
            stage: "downloading",
            bytes_done: item.disk_bytes || 0,
            bytes_total: item.expected_bytes || 0,
            percent: item.expected_bytes > 0 ? Math.round(((item.disk_bytes || 0) / item.expected_bytes) * 100) : 0,
            message: props.t("sp_downloading"),
          },
        }))
      } else {
        setInlineErr(r.data?.error ?? props.t("dm_dl_failed"))
      }
    } finally {
      setBusyKey(null)
    }
  }

  const cancelDownload = async (modelId: string) => {
    setBusyKey(`cancel:${modelId}`)
    try {
      await daemon.modelCancel(modelId)
      props.onToast(`${props.t("dm_cancelled")}: ${modelId}`)
    } finally {
      setBusyKey(null)
    }
  }

  const loadAndUse = async (item: ModelManagerItem) => {
    setInlineErr(null)
    setBusyKey(`load:${item.id}`)
    try {
      if (item.category === "asr") {
        props.onToast(`${props.t("loc_loading")} ${item.name}`)
        const r = await daemon.asrLoad(item.id)
        if (r.ok && r.data?.ok) {
          if (r.data.config) props.onPipelineChanged?.(r.data.config)
          props.onToast(`${item.name} — ${props.t("loc_in_vram")}`)
          await refresh(true)
        } else {
          setInlineErr(r.data?.error ?? "Failed to load speech model")
        }
      } else {
        props.onToast(`${props.t("loc_loading")} ${item.name} (Vulkan GPU)...`)
        const r = await daemon.localProviderConnect({
          provider_id: "local-gguf",
          model: item.id,
          auto_load: true,
        })
        if (r.ok && r.data?.ok) {
          if (r.data.config) props.onPipelineChanged?.(r.data.config)
          const dev = r.data.device ? ` · ${r.data.device}` : ""
          props.onToast(`${item.name} ${props.t("loc_ready_btn")}${dev}`)
          await refresh(true)
        } else {
          setInlineErr(r.data?.error ?? "Failed to start built-in llama-server")
        }
      }
    } finally {
      setBusyKey(null)
    }
  }

  const unloadModel = async (item: ModelManagerItem) => {
    setInlineErr(null)
    setBusyKey(`unload:${item.id}`)
    try {
      if (item.category === "asr") {
        await daemon.asrUnload(item.id)
      } else {
        await daemon.llmStop()
      }
      props.onToast(`${props.t("dm_unloaded")}: ${item.name}`)
      await refresh(true)
    } finally {
      setBusyKey(null)
    }
  }

  const deleteModel = async (item: ModelManagerItem) => {
    setInlineErr(null)
    setBusyKey(`del:${item.id}`)
    setConfirmDeleteId(null)
    try {
      let ok = false
      let freed = 0
      if (item.category === "asr") {
        if (item.is_custom) {
          const r = await daemon.modelsDeleteCustom(item.id)
          ok = Boolean(r?.ok)
          freed = r?.freed_bytes ?? 0
        } else if (item.status === "incomplete") {
          const r = await daemon.modelsRepair(item.id, "clean")
          ok = Boolean(r.ok && r.data?.ok)
          freed = r.data?.freed_bytes ?? 0
        } else {
          const r = await daemon.modelsRepair(item.id, "delete")
          ok = Boolean(r.ok && r.data?.ok)
          freed = r.data?.freed_bytes ?? 0
        }
      } else {
        const r = await daemon.modelDeleteLocal(item.id)
        ok = Boolean(r.ok && r.data?.ok)
        freed = r.data?.freed_bytes ?? 0
      }
      if (ok) {
        props.onToast(`${props.t("dm_deleted")} (${formatBytes(freed)})`)
        await refresh(true)
      } else {
        setInlineErr(props.t("dm_delete_failed"))
      }
    } finally {
      setBusyKey(null)
    }
  }

  const submitCustomUrl = async () => {
    const url = customUrl().trim()
    if (!url) return
    setUrlBusy(true)
    setInlineErr(null)
    try {
      const r = await daemon.modelDownloadUrl({
        url,
        name: customName().trim() || undefined,
        category: customCat(),
      })
      if (r.ok && r.data?.ok && r.data.started) {
        props.onToast(`${props.t("dm_started_dl")}: ${r.data.started}`)
        setCustomUrl("")
        setCustomName("")
        setUrlOpen(false)
        await refresh(true)
      } else {
        setInlineErr(r.data?.error ?? props.t("dm_dl_failed"))
      }
    } finally {
      setUrlBusy(false)
    }
  }

  const importLocalGguf = async (kind: "translation" | "asr") => {
    setInlineErr(null)
    setBusyKey(`import:${kind}`)
    try {
      const r =
        kind === "translation"
          ? await daemon.modelImportLlm()
          : await daemon.modelsAddFile()
      if (r.ok && r.data?.ok) {
        if (!r.data.cancelled) {
          props.onToast(props.t("dm_imported_ok"))
          await refresh(true)
        }
      } else {
        setInlineErr(r.data?.error ?? "Import failed")
      }
    } finally {
      setBusyKey(null)
    }
  }

  const cleanAllPartials = async () => {
    setBusyKey("clean-partials")
    try {
      const r = await daemon.modelsCleanPartials()
      if (r.ok && r.data?.ok) {
        props.onToast(
          `${props.t("dm_cleaned_partials")}: ${r.data.removed ?? 0} (${formatBytes(r.data.freed_bytes)})`,
        )
        await refresh(true)
      }
    } finally {
      setBusyKey(null)
    }
  }

  return (
    <div class="sv-hex-stack sv-dm-root">
      {/* Top ComfyUI-Style Manager Header & Storage Strip */}
      <div class="sv-dm-summary">
        <div class="sv-dm-stats">
          <div class="sv-dm-stat">
            <span class="sv-hex-label">{props.t("dm_stat_installed")}</span>
            <strong class="sv-mono">{counts().installed}</strong>
          </div>
          <div class="sv-dm-stat">
            <span class="sv-hex-label">{props.t("dm_stat_disk")}</span>
            <strong class="sv-mono" dir="ltr">{formatBytes(data()?.total_disk_bytes)}</strong>
          </div>
          <div class="sv-dm-stat">
            <span class="sv-hex-label">{props.t("dm_stat_active")}</span>
            <strong class="sv-mono">
              <Show when={liveDownloadingCount() > 0} fallback="0">
                <span class="sv-dm-live-count">{liveDownloadingCount()}</span>
              </Show>
            </strong>
          </div>
        </div>

        <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
          <button
            type="button"
            class={`${glassClass(urlOpen() ? "teal" : "mint", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => setUrlOpen((v) => !v)}
          >
            + {props.t("dm_download_url")}
          </button>
          <button
            type="button"
            disabled={Boolean(busyKey())}
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void importLocalGguf("translation")}
          >
            {props.t("dm_import_llm")}
          </button>
          <button
            type="button"
            disabled={Boolean(busyKey())}
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void importLocalGguf("asr")}
          >
            {props.t("dm_import_asr")}
          </button>
          <button
            type="button"
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void daemon.modelsOpenFolder()}
          >
            {props.t("dm_open_folder")}
          </button>
          <Show when={(data()?.partial_bytes ?? 0) > 0}>
            <button
              type="button"
              disabled={busyKey() === "clean-partials"}
              class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={() => void cleanAllPartials()}
            >
              {props.t("dm_clean_partials")} ({formatBytes(data()?.partial_bytes)})
            </button>
          </Show>
          <button
            type="button"
            disabled={loading()}
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void refresh(false)}
          >
            {loading() ? "..." : props.t("sys_diag_refresh")}
          </button>
        </div>
      </div>

      {/* Inline Error Banner */}
      <Show when={inlineErr()}>
        {(err) => (
          <div class={`${glassClass("coral", { still: true })} sv-inline-error`} role="alert">
            <div class="sv-inline-error__body">
              <strong>{err()}</strong>
            </div>
            <button
              type="button"
              class="sv-banner-close"
              aria-label={props.t("live_dismiss")}
              onClick={() => setInlineErr(null)}
            >
              ×
            </button>
          </div>
        )}
      </Show>

      {/* Download Custom GGUF via URL Drawer */}
      <Show when={urlOpen()}>
        <div class="sv-group-card sv-dm-url-box">
          <div class="sv-list-row" style={{ "flex-direction": "column", "align-items": "stretch", gap: "8px" }}>
            <div class="sv-row sv-space">
              <strong>{props.t("dm_url_title")}</strong>
              <span class="sv-muted" style={{ "font-size": "11.5px" }}>
                {props.t("dm_url_hint")}
              </span>
            </div>
            <input
              type="url"
              dir="ltr"
              class="sv-input sv-mono"
              placeholder="https://huggingface.co/.../resolve/main/model-Q4_K_M.gguf"
              value={customUrl()}
              onInput={(e) => setCustomUrl(e.currentTarget.value)}
            />
            <div class="sv-row" style={{ gap: "8px", "flex-wrap": "wrap" }}>
              <input
                type="text"
                class="sv-input sv-input--compact"
                style={{ flex: "1", "min-width": "160px" }}
                placeholder={props.t("dm_url_name_ph")}
                value={customName()}
                onInput={(e) => setCustomName(e.currentTarget.value)}
              />
              <div class="g-seg" role="radiogroup" aria-label="Model category">
                <button
                  type="button"
                  role="radio"
                  aria-checked={customCat() === "translation"}
                  class={`g-seg__item ${glassClass(customCat() === "translation" ? "mint" : "gray", { button: true, ripple: true })} ${customCat() === "translation" ? "is-sel" : ""}`}
                  onClick={() => setCustomCat("translation")}
                >
                  {props.t("dm_cat_llm")}
                </button>
                <button
                  type="button"
                  role="radio"
                  aria-checked={customCat() === "asr"}
                  class={`g-seg__item ${glassClass(customCat() === "asr" ? "blue" : "gray", { button: true, ripple: true })} ${customCat() === "asr" ? "is-sel" : ""}`}
                  onClick={() => setCustomCat("asr")}
                >
                  {props.t("dm_cat_asr")}
                </button>
              </div>
              <button
                type="button"
                disabled={urlBusy() || !customUrl().trim()}
                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                onClick={() => void submitCustomUrl()}
              >
                {urlBusy() ? "..." : props.t("dm_start_download")}
              </button>
            </div>
          </div>
        </div>
      </Show>

      {/* Active Download Queue (ComfyUI Manager style) */}
      <Show when={activeTransfers().length > 0}>
        <div class="sv-hex-section">
          <div class="sv-hex-section__head">
            <span class="sv-hex-label">{props.t("dm_queue_title")}</span>
            <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
              {activeTransfers().length}
            </span>
          </div>
          <div class="sv-group-card">
            <For each={activeTransfers()}>
              {(tr) => {
                const isRunning = () => tr.stage === "downloading" || tr.stage === "verifying"
                return (
                  <div class="sv-list-row sv-dm-queue-row">
                    <div class="sv-list-row__main" style={{ width: "100%" }}>
                      <div class="sv-row sv-space" style={{ gap: "8px" }}>
                        <div class="sv-row" style={{ gap: "7px" }}>
                          <span class={`sv-status-dot ${isRunning() ? "is-booting" : tr.stage === "error" ? "is-paused" : ""}`} />
                          <strong class="sv-mono" dir="ltr">{tr.model_id}</strong>
                          <span class={`sv-mini-tag ${tr.stage === "error" ? "is-coral" : isRunning() ? "is-amber" : ""}`}>
                            {tr.stage}
                          </span>
                        </div>
                        <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                          {Math.round(tr.percent)}% · {formatBytes(tr.bytes_done)}
                          {tr.bytes_total > 0 ? ` / ${formatBytes(tr.bytes_total)}` : ""}
                        </span>
                      </div>
                      <div class="sv-meter sv-meter--slim" style={{ "margin-top": "5px" }}>
                        <div class="sv-meter__fill" style={{ width: `${Math.min(100, Math.max(0, tr.percent))}%` }} />
                      </div>
                      <span class="sv-muted" style={{ "font-size": "11.5px", "margin-top": "3px" }}>
                        {tr.message}
                      </span>
                    </div>
                    <div class="sv-list-row__action">
                      <Show
                        when={isRunning()}
                        fallback={
                          <button
                            type="button"
                            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                            onClick={() =>
                              setProgressMap((prev) => {
                                const copy = { ...prev }
                                delete copy[tr.model_id]
                                return copy
                              })
                            }
                          >
                            ×
                          </button>
                        }
                      >
                        <button
                          type="button"
                          disabled={busyKey() === `cancel:${tr.model_id}`}
                          class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void cancelDownload(tr.model_id)}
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
        </div>
      </Show>

      {/* Filter Tabs + Search */}
      <div class="sv-row sv-space" style={{ gap: "8px", "flex-wrap": "wrap" }}>
        <div class="sv-cpick__pills">
          {(
            [
              ["all", props.t("dm_filter_all"), counts().all],
              ["installed", props.t("dm_filter_installed"), counts().installed],
              ["translation", props.t("dm_cat_llm"), counts().translation],
              ["asr", props.t("dm_cat_asr"), counts().asr],
              ["available", props.t("dm_filter_available"), counts().available],
              ...(counts().incomplete > 0 ? ([["incomplete", props.t("loc_incomplete"), counts().incomplete]] as const) : []),
            ] as ReadonlyArray<readonly [FilterTab, string, number]>
          ).map(([id, label, count]) => (
            <button
              type="button"
              class={`sv-pill-btn ${filterTab() === id ? "is-active" : ""}`}
              onClick={() => setFilterTab(id)}
            >
              <span>{label}</span>
              <span class="sv-mono" style={{ opacity: 0.72, "font-size": "10.5px" }}>
                {count}
              </span>
            </button>
          ))}
        </div>

        <input
          type="search"
          class="sv-input sv-input--compact"
          style={{ "min-width": "210px" }}
          placeholder={props.t("dm_search_ph")}
          aria-label={props.t("dm_search_ph")}
          value={searchQuery()}
          onInput={(e) => setSearchQuery(e.currentTarget.value)}
        />
      </div>

      {/* Unified Model Inventory List */}
      <div class="sv-group-card">
        <Show
          when={!loading() || items().length > 0}
          fallback={
            <div class="sv-list-row">
              <span class="sv-muted">{props.t("pc_models_loading")}</span>
            </div>
          }
        >
          <For
            each={filteredItems()}
            fallback={
              <div class="sv-list-row">
                <span class="sv-muted">{props.t("dm_empty")}</span>
              </div>
            }
          >
            {(item) => {
              const prog = () => progressMap()[item.id]
              const isDl = () => item.status === "downloading"
              const isBusy = () => busyKey() !== null
              const isConfirmDel = () => confirmDeleteId() === item.id

              return (
                <div class={`sv-list-row sv-dm-row ${item.loaded ? "is-loaded" : ""}`}>
                  <div class="sv-list-row__main">
                    <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                      <strong>{item.name}</strong>
                      <span class={`sv-mini-tag ${item.category === "translation" ? "is-blue" : "is-teal"}`}>
                        {item.category === "translation" ? "LLM" : "ASR"}
                      </span>
                      <span class="sv-mini-tag">{item.quant}</span>
                      <Show when={item.loaded}>
                        <span class="sv-mini-tag is-green">● {props.t("loc_in_vram")}</span>
                      </Show>
                      <Show when={!item.loaded && item.status === "installed"}>
                        <span class="sv-mini-tag is-green">✓ {props.t("hub_installed")}</span>
                      </Show>
                      <Show when={item.status === "incomplete"}>
                        <span class="sv-mini-tag is-coral">⚠ {props.t("loc_incomplete")}</span>
                      </Show>
                      <Show when={item.source === "hex_shared"}>
                        <span class="sv-mini-tag">{props.t("sp_shared_hex")}</span>
                      </Show>
                      <Show when={item.is_custom}>
                        <span class="sv-mini-tag">{props.t("sp_custom_gguf")}</span>
                      </Show>
                    </div>
                    <span class="sv-muted" style={{ "font-size": "12px" }}>
                      {item.description}
                    </span>
                    <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                      {item.id} · {item.runtime} · {formatBytes(item.disk_bytes || item.expected_bytes)}
                      {item.vram_gb > 0 ? ` · ~${item.vram_gb} GB VRAM` : ""} · {item.languages_label} · {item.license}
                    </span>
                    <Show when={isDl() && prog()}>
                      {(p) => (
                        <div style={{ "margin-top": "5px" }}>
                          <div class="sv-meter sv-meter--slim">
                            <div class="sv-meter__fill" style={{ width: `${Math.min(100, Math.max(0, p().percent))}%` }} />
                          </div>
                          <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "10.5px" }}>
                            {Math.round(p().percent)}% · {p().message}
                          </span>
                        </div>
                      )}
                    </Show>
                  </div>

                  <div class="sv-list-row__action">
                    <Show when={isDl()}>
                      <button
                        type="button"
                        class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => void cancelDownload(item.id)}
                      >
                        {props.t("hub_cancel")}
                      </button>
                    </Show>

                    <Show when={item.status === "installed"}>
                      <Show
                        when={item.loaded}
                        fallback={
                          <button
                            type="button"
                            disabled={isBusy()}
                            class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                            onClick={() => void loadAndUse(item)}
                          >
                            {busyKey() === `load:${item.id}` ? props.t("loc_loading") : props.t("loc_load_use")}
                          </button>
                        }
                      >
                        <button
                          type="button"
                          disabled={isBusy()}
                          class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void unloadModel(item)}
                        >
                          {busyKey() === `unload:${item.id}` ? "..." : props.t("loc_unload")}
                        </button>
                      </Show>
                    </Show>

                    <Show when={item.status === "incomplete"}>
                      <button
                        type="button"
                        disabled={isBusy()}
                        class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => void startDownload(item)}
                      >
                        {props.t("sp_resume")}
                      </button>
                    </Show>

                    <Show when={item.status === "available"}>
                      <button
                        type="button"
                        disabled={isBusy()}
                        class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => void startDownload(item)}
                      >
                        {busyKey() === `dl:${item.id}`
                          ? "..."
                          : `${props.t("hub_download")} (${formatBytes(item.expected_bytes)})`}
                      </button>
                    </Show>

                    <Show when={item.can_delete && !isDl()}>
                      <Show
                        when={isConfirmDel()}
                        fallback={
                          <button
                            type="button"
                            disabled={isBusy()}
                            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                            onClick={() => setConfirmDeleteId(item.id)}
                          >
                            {item.status === "incomplete" ? props.t("sp_clean") : props.t("sp_delete")}
                          </button>
                        }
                      >
                        <button
                          type="button"
                          disabled={isBusy()}
                          class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void deleteModel(item)}
                        >
                          {props.t("sess_confirm_del")}
                        </button>
                      </Show>
                    </Show>
                  </div>
                </div>
              )
            }}
          </For>
        </Show>
      </div>

      {/* Models storage path footer */}
      <Show when={data()?.models_dir}>
        {(dir) => (
          <div class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px", "padding-inline": "4px" }}>
            {props.t("dm_folder_label")}: {dir()}
          </div>
        )}
      </Show>
    </div>
  )
}
