import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import {
  daemon,
  type CatalogModelItem,
  type CatalogProviderItem,
  type ModelPrefRow,
} from "../../lib/daemon.js"
import { lockBodyScroll } from "../../lib/scrollLock.js"
import { ProviderLogo } from "./ProviderLogo.js"
import { modalityLabel } from "./format.js"

interface Props {
  open: boolean
  providers: CatalogProviderItem[]
  t: (k: string) => string
  onClose: () => void
  onToast: (msg: string) => void
}

/**
 * OpenCode `manage.rs`-style bulk model visibility manager:
 *   - Collapsible provider groups (loads models lazily on expand for 60fps across 341 providers)
 *   - Enable All / Disable All per provider
 *   - Pointer drag-to-paint toggle across model visibility rows
 */
export function ManageModelsModal(props: Props) {
  const [query, setQuery] = createSignal("")
  const [expanded, setExpanded] = createSignal<Record<string, boolean>>({})
  const [providerModels, setProviderModels] = createSignal<Record<string, CatalogModelItem[]>>({})
  const [loadingMap, setLoadingMap] = createSignal<Record<string, boolean>>({})
  const [prefsMap, setPrefsMap] = createSignal<Record<string, ModelPrefRow>>({})
  const [paintState, setPaintState] = createSignal<{ hidden: boolean } | null>(null)
  const [pendingBatch, setPendingBatch] = createSignal<ModelPrefRow[]>([])

  const modelKey = (pid: string, mid: string) => `${pid}/${mid}`

  let prefsLoadSeq = 0
  let activeDrain: Promise<void> | null = null

  const loadPrefs = async () => {
    const seq = ++prefsLoadSeq
    // Wait for any in-flight bulk write so a stale server read cannot overwrite it.
    if (activeDrain) await activeDrain.catch(() => undefined)
    const res = await daemon.modelPrefsGet()
    if (seq !== prefsLoadSeq) return
    if (res?.ok) {
      const map: Record<string, ModelPrefRow> = {}
      for (const r of res.prefs ?? []) map[r.model_key] = r
      // Keep any retrying/unsaved rows visible on top of server state.
      for (const row of pendingBatch()) map[row.model_key] = row
      setPrefsMap(map)
    }
  }

  createEffect(() => {
    if (!props.open) return
    untrack(() => {
      setQuery("")
      setPaintState(null)
      void flushPendingBatch()
      void loadPrefs()
      // Pre-expand connected providers so users see their active models immediately.
      const nextExp: Record<string, boolean> = {}
      for (const p of props.providers.filter((x) => x.connected).slice(0, 3)) {
        nextExp[p.id] = true
        void ensureModelsLoaded(p.id)
      }
      setExpanded(nextExp)
    })
  })

  const ensureModelsLoaded = async (pid: string) => {
    if (providerModels()[pid] || loadingMap()[pid]) return
    setLoadingMap((prev) => ({ ...prev, [pid]: true }))
    try {
      const res = await daemon.catalogProviderModels(pid, { include_deprecated: true, limit: 300 })
      if (res?.ok) {
        setProviderModels((prev) => ({ ...prev, [pid]: res.models ?? [] }))
      }
    } finally {
      setLoadingMap((prev) => ({ ...prev, [pid]: false }))
    }
  }

  const toggleExpand = (pid: string) => {
    const next = !expanded()[pid]
    setExpanded((prev) => ({ ...prev, [pid]: next }))
    if (next) void ensureModelsLoaded(pid)
  }

  const flushPendingBatch = (): Promise<void> => {
    if (activeDrain) return activeDrain
    if (pendingBatch().length === 0) return Promise.resolve()
    activeDrain = (async () => {
      try {
        while (true) {
          const batch = pendingBatch()
          if (batch.length === 0) break
          setPendingBatch([])
          let ok = false
          try {
            const res = await daemon.modelPrefsBulk(batch)
            ok = Boolean(res?.ok && res?.data?.ok)
          } catch {
            ok = false
          }
          if (!ok) {
            // Put failed rows back unless newer pending edits for the same model superseded them.
            setPendingBatch((prev) => [
              ...batch.filter((b) => !prev.some((p) => p.model_key === b.model_key)),
              ...prev,
            ])
            props.onToast("Failed to save model visibility changes.")
            break
          }
        }
      } finally {
        activeDrain = null
      }
    })()
    return activeDrain
  }

  const flushPaint = async () => {
    setPaintState(null)
    await flushPendingBatch()
  }

  const closeModal = () => {
    setPaintState(null)
    void flushPendingBatch()
    props.onClose()
  }

  const setRowHidden = (pid: string, mid: string, hidden: boolean, immediate = false) => {
    const key = modelKey(pid, mid)
    const cur = prefsMap()[key]
    const next: ModelPrefRow = {
      model_key: key,
      favorite: Boolean(cur?.favorite),
      hidden,
      last_used_at: cur?.last_used_at ?? 0,
      default_live_variant: cur?.default_live_variant ?? null,
      default_quality_variant: cur?.default_quality_variant ?? null,
    }
    setPrefsMap((prev) => ({ ...prev, [key]: next }))
    if (immediate) {
      void daemon
        .modelPrefsPut(next)
        .then((res) => {
          if (!res?.ok || !res?.data?.ok) {
            props.onToast("Failed to save model visibility changes.")
            void loadPrefs()
          }
        })
        .catch(() => {
          props.onToast("Failed to save model visibility changes.")
          void loadPrefs()
        })
    } else {
      setPendingBatch((prev) => [...prev.filter((r) => r.model_key !== key), next])
    }
  }

  const setAllForProvider = async (pid: string, hidden: boolean) => {
    await ensureModelsLoaded(pid)
    const list = providerModels()[pid] ?? []
    if (list.length === 0) return
    const rows: ModelPrefRow[] = list.map((m) => {
      const key = modelKey(pid, m.id)
      const cur = prefsMap()[key]
      return {
        model_key: key,
        favorite: Boolean(cur?.favorite),
        hidden,
        last_used_at: cur?.last_used_at ?? 0,
        default_live_variant: cur?.default_live_variant ?? null,
        default_quality_variant: cur?.default_quality_variant ?? null,
      }
    })
    setPrefsMap((prev) => {
      const next = { ...prev }
      for (const r of rows) next[r.model_key] = r
      return next
    })
    const res = await daemon.modelPrefsBulk(rows)
    if (res?.ok && res?.data?.ok) {
      props.onToast(`${hidden ? "Hid" : "Enabled"} ${rows.length} models for ${pid}`)
    } else {
      props.onToast("Failed to save model visibility changes.")
      void loadPrefs()
    }
  }

  const filteredProviders = createMemo(() => {
    const q = query().trim().toLowerCase()
    const base = [...props.providers].sort((a, b) => Number(b.connected) - Number(a.connected))
    if (!q) return base
    return base.filter((p) => {
      if (p.name.toLowerCase().includes(q) || p.id.toLowerCase().includes(q)) return true
      const loaded = providerModels()[p.id]
      if (loaded?.some((m) => m.id.toLowerCase().includes(q) || m.name.toLowerCase().includes(q))) return true
      return false
    })
  })

  createEffect(() => {
    if (!props.open) return
    onCleanup(lockBodyScroll())
    const onWinKey = (e: KeyboardEvent) => {
      if (e.key === "Escape") {
        e.preventDefault()
        e.stopImmediatePropagation()
        closeModal()
      }
    }
    const onWinPointerUp = () => {
      void flushPaint()
    }
    const onWinPointerCancel = () => {
      setPaintState(null)
      void flushPendingBatch()
    }
    window.addEventListener("keydown", onWinKey, true)
    window.addEventListener("pointerup", onWinPointerUp, true)
    window.addEventListener("pointercancel", onWinPointerCancel, true)
    onCleanup(() => {
      window.removeEventListener("keydown", onWinKey, true)
      window.removeEventListener("pointerup", onWinPointerUp, true)
      window.removeEventListener("pointercancel", onWinPointerCancel, true)
      prefsLoadSeq++
      setPaintState(null)
      void flushPendingBatch()
    })
  })

  return (
    <Show when={props.open}>
      <Portal>
        <div
          class="sv-modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-label={props.t("manage_title")}
          onClick={(e) => {
            if (e.target === e.currentTarget) closeModal()
          }}
        >
          <div class={`${glassClass("white", { still: true })} sv-manage-modal`}>
            <header class="sv-pmodal__head">
              <div>
                <h2 class="sv-pmodal__title">{props.t("manage_title")}</h2>
                <p class="sv-muted" style={{ "font-size": "12px", margin: "2px 0 0" }}>
                  {props.t("manage_desc")}
                </p>
              </div>
              <button type="button" class="g-dialog__close" aria-label={props.t("set_close")} onClick={closeModal}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                  <path d="M18 6 6 18M6 6l12 12" />
                </svg>
              </button>
            </header>

            <input
              type="search"
              class="sv-input"
              placeholder={props.t("manage_search_ph")}
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value)}
            />

            <div class="sv-manage__list">
              <For each={filteredProviders().slice(0, 80)}>
                {(p) => {
                  const isExp = () => Boolean(expanded()[p.id])
                  const models = () => {
                    const raw = providerModels()[p.id] ?? []
                    const q = query().trim().toLowerCase()
                    if (!q || p.name.toLowerCase().includes(q) || p.id.toLowerCase().includes(q)) return raw
                    return raw.filter((m) => m.id.toLowerCase().includes(q) || m.name.toLowerCase().includes(q))
                  }
                  return (
                    <div class="sv-manage__group">
                      <div class="sv-manage__group-head" onClick={() => toggleExpand(p.id)}>
                        <div class="sv-row" style={{ gap: "8px", flex: "1", "min-width": "0" }}>
                          <span class={`sv-manage__caret ${isExp() ? "is-open" : ""}`}>▸</span>
                          <ProviderLogo id={p.id} name={p.name} size={18} />
                          <strong>{p.name}</strong>
                          <Show when={p.connected}>
                            <span class="sv-mini-tag is-green">●</span>
                          </Show>
                          <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                            {p.model_count}
                          </span>
                        </div>
                        <div class="sv-row" style={{ gap: "6px" }} onClick={(e) => e.stopPropagation()}>
                          <button
                            type="button"
                            class="sv-link-btn"
                            onClick={() => void setAllForProvider(p.id, false)}
                          >
                            {props.t("manage_enable_all")}
                          </button>
                          <button
                            type="button"
                            class="sv-link-btn"
                            onClick={() => void setAllForProvider(p.id, true)}
                          >
                            {props.t("manage_disable_all")}
                          </button>
                        </div>
                      </div>

                      <Show when={isExp()}>
                        <div class="sv-manage__rows">
                          <Show when={loadingMap()[p.id]}>
                            <div class="sv-muted" style={{ padding: "10px 14px", "font-size": "12px" }}>
                              {props.t("cpick_loading")}
                            </div>
                          </Show>
                          <For each={models()}>
                            {(m) => {
                              const hidden = () => Boolean(prefsMap()[modelKey(p.id, m.id)]?.hidden)
                              return (
                                <div
                                  class={`sv-manage__row ${hidden() ? "is-hidden" : ""}`}
                                  onPointerDown={(e) => {
                                    if (e.button !== 0) return
                                    const nextHidden = !hidden()
                                    setPaintState({ hidden: nextHidden })
                                    setRowHidden(p.id, m.id, nextHidden, false)
                                  }}
                                  onPointerEnter={() => {
                                    const ps = paintState()
                                    if (ps) setRowHidden(p.id, m.id, ps.hidden, false)
                                  }}
                                >
                                  <span class="sv-manage__model-main">
                                    <span class="sv-mono" dir="ltr">{m.id}</span>
                                    <span class="sv-mini-tag">{modalityLabel(m.model_type)}</span>
                                  </span>
                                  <button
                                    type="button"
                                    role="switch"
                                    aria-checked={!hidden()}
                                    aria-label={`${m.id} ${hidden() ? "hidden" : "visible"}`}
                                    class={`sv-mini-switch ${hidden() ? "" : "is-on"}`}
                                    style={{
                                      border: "0",
                                      padding: "0",
                                      margin: "0",
                                      "appearance": "none",
                                      "box-sizing": "border-box",
                                      cursor: "pointer",
                                      "font": "inherit",
                                    }}
                                    onPointerDown={(e) => e.stopPropagation()}
                                    onClick={(e) => {
                                      e.stopPropagation()
                                      setRowHidden(p.id, m.id, !hidden(), false)
                                      void flushPaint()
                                    }}
                                  >
                                    <span class="sv-mini-switch__thumb" />
                                  </button>
                                </div>
                              )
                            }}
                          </For>
                        </div>
                      </Show>
                    </div>
                  )
                }}
              </For>
            </div>
          </div>
        </div>
      </Portal>
    </Show>
  )
}
