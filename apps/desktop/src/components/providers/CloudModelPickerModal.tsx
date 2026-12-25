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
import { registerModalLayer } from "../../lib/focusTrap.js"
import { ProviderLogo } from "./ProviderLogo.js"
import { ManageModelsModal } from "./ManageModelsModal.js"
import { formatContext, formatCostPair, formatRouteLabel, isModelExplicitlyFree, modalityLabel, splitHighlight } from "./format.js"

interface Props {
  open: boolean
  title?: string
  initialType?: "chat" | "transcription" | "speech" | "realtime" | "all"
  initialTab?: "browse" | "manage"
  manageProviders?: CatalogProviderItem[]
  nested?: boolean
  connectedProviderIds?: Set<string>
  /** When true (e.g. Fallback picker), locks results strictly to connected providers only. */
  forceConnectedOnly?: boolean
  selectedKey?: string
  t: (k: string) => string
  onClose: () => void
  onSelect: (model: CatalogModelItem, variant?: string) => void
  onConnectProvider?: (providerId: string) => void
  onOpenManage?: () => void
  onToast?: (msg: string) => void
}

const MODALITIES: ReadonlyArray<{ id: string; label: string }> = [
  { id: "chat", label: "MT / Chat" },
  { id: "transcription", label: "ASR" },
  { id: "realtime", label: "Realtime" },
  { id: "speech", label: "TTS" },
  { id: "all", label: "All Types" },
]

function HighlightedText(props: { text: string; query: string }) {
  const parts = () => splitHighlight(props.text, props.query)
  return (
    <Show when={parts()} fallback={<>{props.text}</>}>
      {(p) => (
        <>
          {p().before}
          <mark class="sv-hl">{p().match}</mark>
          {p().after}
        </>
      )}
    </Show>
  )
}

export function CloudModelPickerModal(props: Props) {
  const [activeTab, setActiveTab] = createSignal<"browse" | "manage">(props.initialTab ?? "browse")
  const [query, setQuery] = createSignal("")
  const [modality, setModality] = createSignal<string>(props.initialType ?? "chat")
  const [connectedOnly, setConnectedOnly] = createSignal(false)
  const [freeOnly, setFreeOnly] = createSignal(false)
  const [showDeprecated, setShowDeprecated] = createSignal(false)
  const [showHidden, setShowHidden] = createSignal(false)
  const [loading, setLoading] = createSignal(false)
  const [searchError, setSearchError] = createSignal<string | null>(null)
  const [results, setResults] = createSignal<CatalogModelItem[]>([])
  const [total, setTotal] = createSignal(0)
  const effectiveConnectedOnly = () => Boolean(props.forceConnectedOnly) || connectedOnly()
  const [prefsMap, setPrefsMap] = createSignal<Record<string, ModelPrefRow>>({})
  const [activeIndex, setActiveIndex] = createSignal(0)
  const [variantChoice, setVariantChoice] = createSignal<Record<string, string>>({})
  const [limit, setLimit] = createSignal(80)
  let searchRef: HTMLInputElement | undefined
  let cardRef: HTMLDivElement | undefined
  let debounceTimer: number | undefined
  let focusRaf: number | undefined
  let searchSeq = 0
  let prefsLoadSeq = 0
  let modalSession = 0
  let pickEpoch = 0
  let lastStartedKey: string | null = null
  let pickInFlight = false
  const confirmedPrefs = new Map<string, ModelPrefRow>()
  const prefRevisions = new Map<string, number>()
  const prefWriteQueues = new Map<string, Promise<void>>()

  const modelKey = (m: CatalogModelItem) => `${m.provider_id}/${m.id}`

  const loadPrefs = async () => {
    const seq = ++prefsLoadSeq
    const revisionsAtStart = new Map(prefRevisions)
    // Let queued optimistic writes settle before reading server state.
    const pending = [...prefWriteQueues.values()]
    if (pending.length > 0) await Promise.all(pending.map((p) => p.catch(() => undefined)))
    const res = await daemon.modelPrefsGet()
    if (seq !== prefsLoadSeq) return
    if (res?.ok) {
      const changed = new Set<string>()
      for (const [key, rev] of prefRevisions) {
        if ((revisionsAtStart.get(key) ?? 0) !== rev) changed.add(key)
      }
      const map: Record<string, ModelPrefRow> = {}
      const serverKeys = new Set<string>()
      const current = prefsMap()
      for (const row of res.prefs ?? []) {
        serverKeys.add(row.model_key)
        if (changed.has(row.model_key)) continue
        map[row.model_key] = row
        confirmedPrefs.set(row.model_key, row)
      }
      for (const key of [...confirmedPrefs.keys()]) {
        if (!serverKeys.has(key) && !changed.has(key)) confirmedPrefs.delete(key)
      }
      // Preserve user edits that started while this load was in flight.
      for (const key of changed) {
        const optimistic = current[key]
        if (optimistic) map[key] = optimistic
      }
      setPrefsMap(map)
    }
  }

  const currentSearchKey = (lim: number) =>
    JSON.stringify([
      query().trim(),
      modality(),
      effectiveConnectedOnly(),
      freeOnly(),
      showDeprecated(),
      lim,
    ])

  const runSearch = async (lim = limit()) => {
    const seq = ++searchSeq
    const q = query().trim()
    const tFilter = modality()
    const connOnly = effectiveConnectedOnly()
    const free = freeOnly()
    const dep = showDeprecated()
    lastStartedKey = JSON.stringify([q, tFilter, connOnly, free, dep, lim])
    setLoading(true)
    setSearchError(null)
    try {
      const res = await daemon.catalogSearchModels({
        q: q || undefined,
        type: tFilter === "all" ? undefined : tFilter,
        connected_only: connOnly,
        free,
        include_deprecated: dep,
        voice_default_only: tFilter === "all" ? false : undefined,
        limit: lim,
        offset: 0,
      })
      if (seq !== searchSeq) return
      if (res?.ok) {
        const raw = res.models ?? []
        const models = props.forceConnectedOnly
          ? raw.filter((m) => Boolean(props.connectedProviderIds?.has(m.provider_id)))
          : raw
        setResults(models)
        setTotal(props.forceConnectedOnly ? models.length : (res.total ?? models.length))
      } else {
        setResults([])
        setTotal(0)
        setSearchError("Failed to load models from local daemon.")
      }
    } catch {
      if (seq !== searchSeq) return
      setResults([])
      setTotal(0)
      setSearchError("Failed to reach local daemon while searching models.")
    } finally {
      if (seq === searchSeq) setLoading(false)
    }
  }

  const enqueuePrefWrite = (key: string, row: ModelPrefRow): Promise<boolean> => {
    const previous = prefWriteQueues.get(key) ?? Promise.resolve()
    const attempt = previous
      .catch(() => undefined)
      .then(async () => {
        try {
          const res = await daemon.modelPrefsPut(row)
          if (!res?.ok || !res?.data?.ok) return false
          confirmedPrefs.set(key, row)
          return true
        } catch {
          return false
        }
      })
    const tail = attempt.then(() => undefined)
    prefWriteQueues.set(key, tail)
    void tail.finally(() => {
      if (prefWriteQueues.get(key) === tail) prefWriteQueues.delete(key)
    })
    return attempt
  }

  const rollbackPref = (key: string, rev: number) => {
    if (prefRevisions.get(key) !== rev) return
    setPrefsMap((prev) => {
      const next = { ...prev }
      const confirmed = confirmedPrefs.get(key)
      if (confirmed) next[key] = confirmed
      else delete next[key]
      return next
    })
  }

  createEffect(() => {
    if (!props.open) {
      if (debounceTimer !== undefined) {
        window.clearTimeout(debounceTimer)
        debounceTimer = undefined
      }
      if (focusRaf !== undefined) {
        window.cancelAnimationFrame(focusRaf)
        focusRaf = undefined
      }
      searchSeq++
      prefsLoadSeq++
      lastStartedKey = null
      pickInFlight = false
      pickEpoch++
      modalSession++
      setLoading(false)
      setResults([])
      setTotal(0)
      setSearchError(null)
      return
    }
    onCleanup(lockBodyScroll())
    untrack(() => {
      modalSession++
      pickEpoch++
      pickInFlight = false
      setModality(props.initialType ?? "chat")
      setConnectedOnly(Boolean(props.forceConnectedOnly))
      setQuery("")
      setResults([])
      setTotal(0)
      setSearchError(null)
      setActiveIndex(0)
      setLimit(80)
      void loadPrefs()
      void runSearch(80)
      if (focusRaf !== undefined) window.cancelAnimationFrame(focusRaf)
      focusRaf = window.requestAnimationFrame(() => {
        focusRaf = undefined
        if (props.open) searchRef?.focus()
      })
    })
  })

  createEffect(() => {
    if (!props.open) {
      if (debounceTimer !== undefined) {
        window.clearTimeout(debounceTimer)
        debounceTimer = undefined
      }
      return
    }
    const key = currentSearchKey(limit())
    if (debounceTimer !== undefined) {
      window.clearTimeout(debounceTimer)
      debounceTimer = undefined
    }
    if (key === lastStartedKey) return
    debounceTimer = window.setTimeout(() => {
      debounceTimer = undefined
      if (!props.open) return
      const currentKey = currentSearchKey(limit())
      if (currentKey === lastStartedKey) return
      void runSearch(limit())
    }, 120)
  })

  onCleanup(() => {
    if (debounceTimer !== undefined) {
      window.clearTimeout(debounceTimer)
      debounceTimer = undefined
    }
    if (focusRaf !== undefined) {
      window.cancelAnimationFrame(focusRaf)
      focusRaf = undefined
    }
    searchSeq++
    prefsLoadSeq++
    modalSession++
    pickEpoch++
  })

  const visibleItems = createMemo(() => {
    const prefs = prefsMap()
    const conn = props.connectedProviderIds ?? new Set<string>()
    const incHidden = showHidden()
    const items = results().filter((m) => {
      if (!incHidden && prefs[modelKey(m)]?.hidden) return false
      return true
    })

    const rankOf = (m: CatalogModelItem) => {
      const p = prefs[modelKey(m)]
      if (p?.favorite) return 0
      if (p && p.last_used_at > 0) return 1
      if (conn.has(m.provider_id)) return 2
      if (isModelExplicitlyFree(m)) return 3
      return 4
    }

    return [...items].sort((a, b) => {
      const ra = rankOf(a)
      const rb = rankOf(b)
      if (ra !== rb) return ra - rb
      if (ra === 1) {
        return (prefs[modelKey(b)]?.last_used_at ?? 0) - (prefs[modelKey(a)]?.last_used_at ?? 0)
      }
      return 0
    })
  })

  createEffect(() => {
    const len = visibleItems().length
    setActiveIndex((i) => {
      if (len <= 0) return 0
      if (i < 0) return 0
      return i >= len ? len - 1 : i
    })
  })

  const sectionLabelFor = (m: CatalogModelItem): string => {
    const p = prefsMap()[modelKey(m)]
    if (p?.favorite) return "Favorites"
    if (p && p.last_used_at > 0) return "Recent"
    if (props.connectedProviderIds?.has(m.provider_id)) return "Connected"
    if (isModelExplicitlyFree(m)) return "Free Tier"
    return "All Catalog Models"
  }

  const toggleFavorite = async (m: CatalogModelItem, e: MouseEvent) => {
    e.stopPropagation()
    const key = modelKey(m)
    const cur = prefsMap()[key]
    const next: ModelPrefRow = {
      model_key: key,
      favorite: !cur?.favorite,
      hidden: Boolean(cur?.hidden),
      last_used_at: cur?.last_used_at ?? 0,
      default_live_variant: cur?.default_live_variant ?? null,
      default_quality_variant: cur?.default_quality_variant ?? null,
    }
    const rev = (prefRevisions.get(key) ?? 0) + 1
    prefRevisions.set(key, rev)
    setPrefsMap((prev) => ({ ...prev, [key]: next }))
    const ok = await enqueuePrefWrite(key, next)
    if (!ok) rollbackPref(key, rev)
  }

  const pickItem = async (m: CatalogModelItem) => {
    if (pickInFlight) return
    const isConnected = Boolean(props.connectedProviderIds?.has(m.provider_id))
    // Never allow selecting a disconnected provider's model via row click or Enter.
    if (props.connectedProviderIds && !isConnected) {
      if (props.onConnectProvider) {
        props.onClose()
        props.onConnectProvider(m.provider_id)
      }
      return
    }
    pickInFlight = true
    const session = modalSession
    const epoch = pickEpoch
    try {
      const key = modelKey(m)
      const v = variantChoice()[key] || m.default_variant || undefined
      const cur = prefsMap()[key]
      const next: ModelPrefRow = {
        model_key: key,
        favorite: Boolean(cur?.favorite),
        hidden: Boolean(cur?.hidden),
        last_used_at: Math.floor(Date.now() / 1000),
        default_live_variant: cur?.default_live_variant ?? null,
        default_quality_variant: cur?.default_quality_variant ?? null,
      }
      const rev = (prefRevisions.get(key) ?? 0) + 1
      prefRevisions.set(key, rev)
      setPrefsMap((prev) => ({ ...prev, [key]: next }))
      const ok = await enqueuePrefWrite(key, next)
      if (!ok) rollbackPref(key, rev)
      // The modal was closed or reopened while the pref write was in flight.
      if (session !== modalSession || !props.open) return
      props.onSelect(m, v)
      props.onClose()
    } finally {
      if (epoch === pickEpoch) pickInFlight = false
    }
  }

  const hasManageTab = () => Boolean(props.manageProviders && props.manageProviders.length > 0 && !props.forceConnectedOnly)

  createEffect(() => {
    if (!props.open) return
    setActiveTab(hasManageTab() ? (props.initialTab ?? "browse") : "browse")
  })

  createEffect(() => {
    if (!props.open) return
    onCleanup(registerModalLayer(() => cardRef, () => props.onClose()))
    const onWinKey = (e: KeyboardEvent) => {
      if (activeTab() !== "browse") return
      const items = visibleItems()
      if (e.key === "ArrowDown") {
        e.preventDefault()
        setActiveIndex((i) => {
          const next = Math.min(Math.max(0, items.length - 1), i + 1)
          requestAnimationFrame(() => document.getElementById(`sv-cpick-opt-${next}`)?.scrollIntoView({ block: "nearest" }))
          return next
        })
      } else if (e.key === "ArrowUp") {
        e.preventDefault()
        setActiveIndex((i) => {
          const next = Math.max(0, i - 1)
          requestAnimationFrame(() => document.getElementById(`sv-cpick-opt-${next}`)?.scrollIntoView({ block: "nearest" }))
          return next
        })
      } else if (e.key === "Enter") {
        const target = e.target as HTMLElement | null
        if (target && target.closest("button, a, select, summary")) return
        if (loading() || searchError()) return
        const idx = Math.min(Math.max(0, activeIndex()), items.length - 1)
        if (items[idx]) {
          e.preventDefault()
          void pickItem(items[idx])
        }
      }
    }
    window.addEventListener("keydown", onWinKey, true)
    onCleanup(() => window.removeEventListener("keydown", onWinKey, true))
  })

  return (
    <Show when={props.open}>
      <Portal>
        <div
          class={`sv-modal-backdrop ${props.nested ? "sv-modal-backdrop--nested" : ""}`}
          role="dialog"
          aria-modal="true"
          aria-label={props.title || props.t("cpick_title")}
          onClick={(e) => {
            if (e.target === e.currentTarget) props.onClose()
          }}
        >
          <div ref={cardRef} class={`${glassClass("white", { still: true })} sv-cpick-modal`}>
            <header class="sv-pmodal__head">
              <div>
                <h2 class="sv-pmodal__title">
                  {activeTab() === "manage" ? props.t("manage_title") : (props.title || props.t("cpick_title"))}
                </h2>
                <Show when={activeTab() === "browse"}>
                  <p class="sv-muted" style={{ "font-size": "12px", margin: "2px 0 0" }}>
                    {total().toLocaleString()} {props.t("cpick_models_found")} · ↑↓ Enter Esc
                  </p>
                </Show>
              </div>
              <div class="sv-row" style={{ gap: "6px" }}>
                <Show when={!hasManageTab() && props.onOpenManage}>
                  <button
                    type="button"
                    class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => {
                      props.onClose()
                      props.onOpenManage?.()
                    }}
                  >
                    {props.t("hub_manage_models")}
                  </button>
                </Show>
                <button type="button" class="g-dialog__close" aria-label={props.t("set_close")} onClick={props.onClose}>
                  <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                    <path d="M18 6 6 18M6 6l12 12" />
                  </svg>
                </button>
              </div>
            </header>

            <Show when={hasManageTab()}>
              <div class="sv-pmodal__tabs" role="tablist">
                <button
                  type="button"
                  role="tab"
                  aria-selected={activeTab() === "browse"}
                  class={`sv-pmodal__tab ${activeTab() === "browse" ? "is-active" : ""}`}
                  onClick={() => setActiveTab("browse")}
                >
                  {props.t("hub_browse_models")}
                </button>
                <button
                  type="button"
                  role="tab"
                  aria-selected={activeTab() === "manage"}
                  class={`sv-pmodal__tab ${activeTab() === "manage" ? "is-active" : ""}`}
                  onClick={() => setActiveTab("manage")}
                >
                  {props.t("hub_manage_models")}
                </button>
              </div>
            </Show>

            <Show when={activeTab() === "manage" && hasManageTab()}>
              <ManageModelsModal
                open={props.open && activeTab() === "manage"}
                embedded
                providers={props.manageProviders!}
                t={props.t}
                onToast={props.onToast ?? (() => undefined)}
              />
            </Show>

            <Show when={activeTab() === "browse"}>
            <div class="sv-cpick__controls">
              <input
                ref={searchRef}
                type="search"
                class="sv-input"
                dir="ltr"
                aria-label={props.t("cpick_search_ph")}
                aria-controls="sv-cpick-listbox"
                aria-activedescendant={visibleItems().length > 0 ? `sv-cpick-opt-${activeIndex()}` : undefined}
                placeholder={props.t("cpick_search_ph")}
                value={query()}
                onInput={(e) => {
                  setQuery(e.currentTarget.value)
                  setResults([])
                  setTotal(0)
                  setActiveIndex(0)
                }}
              />
              <div class="sv-cpick__filters">
                <div class="sv-cpick__pills" role="tablist" aria-label={props.t("cpick_modality_aria")}>
                  <For each={MODALITIES}>
                    {(mod) => (
                      <button
                        type="button"
                        role="tab"
                        aria-selected={modality() === mod.id}
                        class={`sv-pill-btn ${modality() === mod.id ? "is-active" : ""}`}
                        onClick={() => {
                          setModality(mod.id)
                          setResults([])
                          setTotal(0)
                          setActiveIndex(0)
                        }}
                      >
                        {mod.label}
                      </button>
                    )}
                  </For>
                </div>
                <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                  <button
                    type="button"
                    disabled={Boolean(props.forceConnectedOnly)}
                    title={props.forceConnectedOnly ? "Fallback models must be connected APIs" : undefined}
                    class={`sv-pill-btn ${effectiveConnectedOnly() ? "is-active" : ""}`}
                    onClick={() => {
                      if (props.forceConnectedOnly) return
                      setConnectedOnly((v) => !v)
                      setResults([])
                      setTotal(0)
                      setActiveIndex(0)
                    }}
                  >
                    {props.t("cpick_connected_only")}
                  </button>
                  <button
                    type="button"
                    class={`sv-pill-btn ${freeOnly() ? "is-active" : ""}`}
                    onClick={() => {
                      setFreeOnly((v) => !v)
                      setActiveIndex(0)
                    }}
                  >
                    {props.t("cpick_free_only")}
                  </button>
                  <button
                    type="button"
                    class={`sv-pill-btn ${showDeprecated() ? "is-active" : ""}`}
                    onClick={() => {
                      setShowDeprecated((v) => !v)
                      setActiveIndex(0)
                    }}
                  >
                    {props.t("cpick_deprecated")}
                  </button>
                  <button
                    type="button"
                    class={`sv-pill-btn ${showHidden() ? "is-active" : ""}`}
                    onClick={() => {
                      setShowHidden((v) => !v)
                      setActiveIndex(0)
                    }}
                  >
                    {props.t("cpick_hidden")}
                  </button>
                </div>
              </div>
            </div>

            <div id="sv-cpick-listbox" class="sv-cpick__list" role="listbox">
              <Show when={searchError()}>
                <div class="sv-alert-inline" role="alert" style={{ margin: "8px 10px" }}>
                  {searchError()}
                  <button
                    type="button"
                    class="sv-link-btn"
                    style={{ "margin-inline-start": "8px" }}
                    onClick={() => void runSearch(limit())}
                  >
                    Retry
                  </button>
                </div>
              </Show>
              <Show when={!searchError() && loading()}>
                <div class="sv-cpick__empty">{props.t("cpick_loading")}</div>
              </Show>
              <Show when={!searchError() && !loading() && visibleItems().length === 0}>
                <div class="sv-cpick__empty">
                  {props.forceConnectedOnly && (props.connectedProviderIds?.size ?? 0) === 0
                    ? "Connect a provider API key first to add it as a fallback model."
                    : props.t("cpick_empty")}
                </div>
              </Show>

              <For each={visibleItems()}>
                {(m, idx) => {
                  const key = () => modelKey(m)
                  const isFav = () => Boolean(prefsMap()[key()]?.favorite)
                  const isConn = () => Boolean(props.connectedProviderIds?.has(m.provider_id))
                  const isSelected = () => props.selectedKey === key()
                  const prevLabel = () => {
                    const i = idx()
                    return i > 0 ? sectionLabelFor(visibleItems()[i - 1]) : null
                  }
                  const curLabel = () => sectionLabelFor(m)
                  const isFree = () => isModelExplicitlyFree(m)

                  return (
                    <>
                      <Show when={curLabel() !== prevLabel()}>
                        <div class="sv-cpick__section">{curLabel()}</div>
                      </Show>
                      <div
                        id={`sv-cpick-opt-${idx()}`}
                        role="option"
                        aria-selected={activeIndex() === idx()}
                        class={`sv-cpick__row ${activeIndex() === idx() ? "is-active" : ""} ${isSelected() ? "is-current" : ""}`}
                        onMouseEnter={() => setActiveIndex(idx())}
                        onClick={() => void pickItem(m)}
                      >
                        <button
                          type="button"
                          class={`sv-star-btn ${isFav() ? "is-fav" : ""}`}
                          title={isFav() ? "Unfavorite" : "Favorite"}
                          onClick={(e) => void toggleFavorite(m, e)}
                        >
                          {isFav() ? "★" : "☆"}
                        </button>
                        <ProviderLogo id={m.provider_id} size={18} />
                        <div class="sv-cpick__main">
                          <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                            <strong class="sv-cpick__name">
                              <HighlightedText text={m.name || m.id} query={query()} />
                            </strong>
                            <span class="sv-mini-tag">{modalityLabel(m.model_type)}</span>
                            <Show when={isFree()}>
                              <span class="sv-mini-tag is-green">FREE</span>
                            </Show>
                            <Show when={m.cost.promotion}>
                              <span class="sv-mini-tag is-amber">PROMO</span>
                            </Show>
                            <Show when={m.status === "deprecated"}>
                              <span class="sv-mini-tag is-coral">DEPRECATED</span>
                            </Show>
                            <Show when={m.status === "beta" || m.status === "alpha"}>
                              <span class="sv-mini-tag">{m.status.toUpperCase()}</span>
                            </Show>
                            <Show when={m.speeds.length > 0}>
                              <span class="sv-mini-tag is-amber">⚡ {m.speeds.length}</span>
                            </Show>
                          </div>
                          <div class="sv-cpick__meta sv-mono" dir="ltr">
                            <span>
                              <HighlightedText text={formatRouteLabel(m.provider_id, m.id)} query={query()} />
                            </span>
                            <Show when={formatContext(m.limit.context)}>
                              <span>· {formatContext(m.limit.context)} ctx</span>
                            </Show>
                            <span>· {formatCostPair(m)}</span>
                            <Show when={m.release_date}>
                              <span>· {m.release_date}</span>
                            </Show>
                          </div>
                        </div>

                        <div class="sv-cpick__right" onClick={(e) => e.stopPropagation()}>
                          <Show when={m.variants.length > 0}>
                            <div class="sv-cpick__variants">
                              <For each={m.variants.slice(0, 3)}>
                                {(v) => {
                                  const sel = () => (variantChoice()[key()] ?? m.default_variant) === v.id
                                  return (
                                    <button
                                      type="button"
                                      class={`sv-pill-btn sv-pill-btn--xs ${sel() ? "is-active" : ""}`}
                                      onClick={() =>
                                        setVariantChoice((prev) => ({ ...prev, [key()]: v.id }))
                                      }
                                    >
                                      {v.label}
                                    </button>
                                  )
                                }}
                              </For>
                            </div>
                          </Show>
                          <Show
                            when={isConn() || !props.onConnectProvider}
                            fallback={
                              <button
                                type="button"
                                class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                                onClick={() => {
                                  props.onClose()
                                  props.onConnectProvider?.(m.provider_id)
                                }}
                              >
                                {props.t("local_connect")}
                              </button>
                            }
                          >
                            <button
                              type="button"
                              class={`${glassClass(isSelected() ? "green" : "blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                              onClick={() => void pickItem(m)}
                            >
                              {isSelected() ? props.t("cpick_active") : props.t("cpick_use")}
                            </button>
                          </Show>
                        </div>
                      </div>
                    </>
                  )
                }}
              </For>

              <Show when={results().length < total()}>
                <div class="sv-cpick__more">
                  <button
                    type="button"
                    disabled={loading()}
                    class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => setLimit((l) => l + 80)}
                  >
                    {loading()
                      ? props.t("cpick_loading")
                      : `${props.t("hub_load_more")} (${(total() - results().length).toLocaleString()})`}
                  </button>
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
