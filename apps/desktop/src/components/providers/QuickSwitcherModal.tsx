import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import {
  daemon,
  type CatalogModelItem,
  type PipelineConfig,
} from "../../lib/daemon.js"
import { lockBodyScroll } from "../../lib/scrollLock.js"
import { ProviderLogo } from "./ProviderLogo.js"
import { formatCostPair, modalityLabel } from "./format.js"

interface ActionItem {
  id: string
  kind: "action" | "model" | "policy"
  title: string
  subtitle: string
  providerId?: string
  model?: CatalogModelItem
  run: () => void | Promise<void>
}

interface Props {
  open: boolean
  pipeSummary: PipelineConfig | null
  t: (k: string) => string
  onClose: () => void
  onPipelineChanged: (cfg: PipelineConfig) => void
  onOpenHub: (tier: "local" | "cloud-api") => void
  onOpenSettings: (tab: "appearance" | "local" | "overlay" | "pipeline" | "system") => void
  onToast: (msg: string) => void
}

/**
 * Global `Ctrl+K` quick switcher: hot-swap live translation model, variant policy,
 * prompt preset, or Privacy Mode without interrupting an active listening session.
 */
export function QuickSwitcherModal(props: Props) {
  const [query, setQuery] = createSignal("")
  const [connectedModels, setConnectedModels] = createSignal<CatalogModelItem[]>([])
  const [activeIndex, setActiveIndex] = createSignal(0)
  const [error, setError] = createSignal<string | null>(null)
  let inputRef: HTMLInputElement | undefined
  let modelsSeq = 0
  let patching = false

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

  createEffect(() => {
    if (!props.open) {
      modelsSeq++
      return
    }
    setQuery("")
    setActiveIndex(0)
    setError(null)
    requestAnimationFrame(() => inputRef?.focus())
    const seq = ++modelsSeq
    void daemon
      .catalogSearchModels({ type: "chat", connected_only: true, limit: 40 })
      .then((res) => {
        if (seq !== modelsSeq || !props.open) return
        if (res?.ok) setConnectedModels(res.models ?? [])
      })
      .catch(() => undefined)
    onCleanup(() => {
      modelsSeq++
    })
  })

  const patchPipe = async (patch: Partial<PipelineConfig>, toast: string) => {
    if (patching) return
    patching = true
    setError(null)
    try {
      const cur = props.pipeSummary ?? (await daemon.pipelineGet())
      if (!cur) {
        setError("Could not load current pipeline settings.")
        return
      }
      const next: PipelineConfig = { ...cur, ...patch }
      const res = await daemon.pipelineSet(next)
      if (!res.ok || !res.data?.ok) {
        setError(responseErrorText(res.data) || "Failed to update pipeline settings.")
        return
      }
      const saved = res.data.config ?? next
      props.onPipelineChanged(saved)
      props.onToast(toast)
      props.onClose()
    } catch {
      setError("Failed to update pipeline settings.")
    } finally {
      patching = false
    }
  }

  const actions = createMemo<ActionItem[]>(() => {
    const cfg = props.pipeSummary
    const list: ActionItem[] = [
      {
        id: "open-cloud-hub",
        kind: "action",
        title: props.t("qswitch_open_providers"),
        subtitle: "Browse 341 providers & 11,957+ models",
        run: () => {
          props.onOpenHub("cloud-api")
          props.onClose()
        },
      },
      {
        id: "open-local-hub",
        kind: "action",
        title: props.t("qswitch_open_local"),
        subtitle: "LM Studio · Ollama · llama-server · transcribe.cpp",
        run: () => {
          props.onOpenHub("local")
          props.onClose()
        },
      },
      {
        id: "open-pipeline",
        kind: "action",
        title: props.t("qswitch_open_pipeline"),
        subtitle: "Fallback chain, budgets, usage & export",
        run: () => {
          props.onOpenSettings("pipeline")
          props.onClose()
        },
      },
      {
        id: "toggle-privacy",
        kind: "policy",
        title: cfg?.privacy_mode ? props.t("qswitch_privacy_off") : props.t("qswitch_privacy_on"),
        subtitle: "Hard lock: block all cloud API & env fallback when ON",
        run: () =>
          patchPipe(
            { privacy_mode: !cfg?.privacy_mode },
            !cfg?.privacy_mode ? "Privacy Mode ON (local only)" : "Privacy Mode OFF (cloud allowed)",
          ),
      },
      ...(
        [
          ["fastest", "Live Variant: Fastest", "Minimum TTFT reasoning/thinking"],
          ["balanced", "Live Variant: Balanced", "Moderate reasoning when supported"],
          ["quality", "Live Variant: Quality", "Maximum reasoning depth"],
        ] as const
      ).map(([pol, title, subtitle]) => ({
        id: `policy-${pol}`,
        kind: "policy" as const,
        title,
        subtitle,
        run: () => patchPipe({ live_variant_policy: pol }, `Variant policy → ${pol}`),
      })),
      ...(
        [
          ["anime", "Tone: Anime / Cinema"],
          ["daily", "Tone: Daily Conversation"],
          ["esports", "Tone: Gaming / Esports"],
          ["technical", "Tone: Technical / Coding"],
        ] as const
      ).map(([preset, title]) => ({
        id: `preset-${preset}`,
        kind: "policy" as const,
        title,
        subtitle: "Hot-swap subtitle translation prompt preset",
        run: () => patchPipe({ prompt_preset: preset }, `Tone preset → ${preset}`),
      })),
    ]

    for (const m of connectedModels()) {
      list.push({
        id: `model-${m.provider_id}-${m.id}`,
        kind: "model",
        title: `${m.provider_id}/${m.id}`,
        subtitle: `${m.name} · ${modalityLabel(m.model_type)} · ${formatCostPair(m)}`,
        providerId: m.provider_id,
        model: m,
        run: () =>
          patchPipe(
            {
              translation_tier: "cloud-api",
              translation_provider_id: m.provider_id,
              translation_model: m.id,
            },
            `Live translator → ${m.provider_id}/${m.id}`,
          ),
      })
    }
    return list
  })

  const filtered = createMemo(() => {
    const q = query().trim().toLowerCase()
    if (!q) return actions().slice(0, 30)
    return actions()
      .filter(
        (a) =>
          a.title.toLowerCase().includes(q) ||
          a.subtitle.toLowerCase().includes(q),
      )
      .slice(0, 35)
  })

  createEffect(() => {
    if (!props.open) return
    onCleanup(lockBodyScroll())
    const onWinKey = (e: KeyboardEvent) => {
      const items = filtered()
      if (e.key === "Escape") {
        e.preventDefault()
        e.stopImmediatePropagation()
        props.onClose()
      } else if (e.key === "ArrowDown") {
        e.preventDefault()
        setActiveIndex((i) => Math.min(Math.max(0, items.length - 1), i + 1))
      } else if (e.key === "ArrowUp") {
        e.preventDefault()
        setActiveIndex((i) => Math.max(0, i - 1))
      } else if (e.key === "Enter" && items.length > 0) {
        const idx = Math.min(Math.max(0, activeIndex()), items.length - 1)
        const item = items[idx]
        if (item) {
          e.preventDefault()
          void item.run()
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
          class="sv-modal-backdrop sv-modal-backdrop--top"
          role="dialog"
          aria-modal="true"
          aria-label={props.t("qswitch_title")}
          onClick={(e) => {
            if (e.target === e.currentTarget) props.onClose()
          }}
        >
          <div class={`${glassClass("white", { still: true })} sv-qswitch-modal`}>
            <input
              ref={inputRef}
              type="search"
              class="sv-input sv-qswitch__input"
              placeholder={props.t("qswitch_search_ph")}
              value={query()}
              onInput={(e) => {
                setQuery(e.currentTarget.value)
                setActiveIndex(0)
                setError(null)
              }}
            />
            <Show when={error()}>
              {(err) => (
                <div class="sv-pmodal__note is-error" role="alert" style={{ margin: "0" }}>
                  {err()}
                </div>
              )}
            </Show>
            <div class="sv-qswitch__list" role="listbox">
              <For each={filtered()}>
                {(item, idx) => (
                  <button
                    type="button"
                    role="option"
                    aria-selected={activeIndex() === idx()}
                    class={`sv-qswitch__row ${activeIndex() === idx() ? "is-active" : ""}`}
                    onMouseEnter={() => setActiveIndex(idx())}
                    onClick={() => void item.run()}
                  >
                    <Show when={item.providerId}>
                      {(pid) => <ProviderLogo id={pid()} size={16} />}
                    </Show>
                    <span class="sv-qswitch__body">
                      <span class="sv-qswitch__title">{item.title}</span>
                      <span class="sv-qswitch__sub">{item.subtitle}</span>
                    </span>
                    <span class="sv-mini-tag">{item.kind}</span>
                  </button>
                )}
              </For>
              <Show when={filtered().length === 0}>
                <div class="sv-cpick__empty">{props.t("cpick_empty")}</div>
              </Show>
            </div>
          </div>
        </div>
      </Portal>
    </Show>
  )
}
