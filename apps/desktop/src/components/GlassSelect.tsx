import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"

export interface GlassSelectOption {
  value: string
  label: string
  hint?: string
  dot?: "live" | "ready" | "idle"
  disabled?: boolean
}

interface Props {
  id?: string
  value: string
  options: GlassSelectOption[]
  onChange: (value: string) => void
  ariaLabel?: string
  title?: string
  placeholder?: string
  disabled?: boolean
  size?: "sm" | "md" | "pill"
  searchable?: boolean
  searchPlaceholder?: string
  emptyLabel?: string
  resetAfterSelect?: boolean
  align?: "start" | "end"
  maxWidth?: string
  minMenuWidth?: number
  class?: string
  onOpen?: () => void
  leadingIcon?: "audio" | "lang" | "export" | "tone"
}

export function GlassSelect(props: Props) {
  const [open, setOpen] = createSignal(false)
  const [query, setQuery] = createSignal("")
  const [activeIdx, setActiveIdx] = createSignal(0)
  const [menuStyle, setMenuStyle] = createSignal<Record<string, string>>({})
  let triggerRef: HTMLButtonElement | undefined
  let menuRef: HTMLDivElement | undefined
  let searchRef: HTMLInputElement | undefined

  const selectedOption = createMemo(() =>
    props.options.find((o) => o.value === props.value),
  )

  const displayLabel = createMemo(() => {
    if (props.resetAfterSelect) return props.placeholder ?? props.options[0]?.label ?? ""
    return selectedOption()?.label ?? props.placeholder ?? props.options[0]?.label ?? ""
  })

  const showSearch = createMemo(() =>
    props.searchable ?? props.options.length >= 9,
  )

  const filtered = createMemo(() => {
    const q = query().trim().toLowerCase()
    if (!q) return props.options
    return props.options.filter(
      (o) =>
        o.label.toLowerCase().includes(q) ||
        o.value.toLowerCase().includes(q) ||
        (o.hint?.toLowerCase().includes(q) ?? false),
    )
  })

  const computePosition = () => {
    if (!triggerRef) return
    const rect = triggerRef.getBoundingClientRect()
    const isRtl = document.documentElement.dir === "rtl"
    const minW = props.minMenuWidth ?? Math.max(rect.width, 196)
    const maxW = Math.min(340, window.innerWidth - 20)
    const width = Math.max(Math.min(minW, maxW), Math.min(rect.width, maxW))

    const spaceBelow = window.innerHeight - rect.bottom - 12
    const spaceAbove = rect.top - 12
    const estHeight = Math.min(320, filtered().length * 40 + (showSearch() ? 52 : 16))
    const openUp = spaceBelow < estHeight && spaceAbove > spaceBelow
    const maxH = Math.max(120, Math.min(320, (openUp ? spaceAbove : spaceBelow) - 6))

    const alignEnd = props.align === "end"
    let left = alignEnd
      ? (isRtl ? rect.left : rect.right - width)
      : (isRtl ? rect.right - width : rect.left)
    left = Math.max(10, Math.min(window.innerWidth - width - 10, left))

    const style: Record<string, string> = {
      position: "fixed",
      width: `${Math.round(width)}px`,
      left: `${Math.round(left)}px`,
      "max-height": `${Math.round(maxH)}px`,
    }
    if (openUp) {
      style.bottom = `${Math.round(window.innerHeight - rect.top + 6)}px`
      style["transform-origin"] = "bottom center"
    } else {
      style.top = `${Math.round(rect.bottom + 6)}px`
      style["transform-origin"] = "top center"
    }
    setMenuStyle(style)
  }

  const closeMenu = () => {
    setOpen(false)
    setQuery("")
  }

  const openMenu = () => {
    if (props.disabled) return
    props.onOpen?.()
    setQuery("")
    const idx = Math.max(0, props.options.findIndex((o) => o.value === props.value))
    setActiveIdx(idx)
    setOpen(true)
    computePosition()
    requestAnimationFrame(() => {
      computePosition()
      if (showSearch()) searchRef?.focus()
    })
  }

  const pickOption = (opt: GlassSelectOption) => {
    if (opt.disabled) return
    props.onChange(opt.value)
    closeMenu()
    triggerRef?.focus()
  }

  createEffect(() => {
    if (!open()) return
    const _len = filtered().length
    computePosition()
    const onPointerDown = (e: PointerEvent) => {
      const target = e.target as Node | null
      if (!target) return
      if (triggerRef?.contains(target) || menuRef?.contains(target)) return
      closeMenu()
    }
    const onKeyDown = (e: KeyboardEvent) => {
      const list = filtered()
      if (e.key === "Escape") {
        e.preventDefault()
        e.stopPropagation()
        closeMenu()
        triggerRef?.focus()
      } else if (e.key === "ArrowDown") {
        e.preventDefault()
        setActiveIdx((i) => Math.min(Math.max(0, list.length - 1), i + 1))
      } else if (e.key === "ArrowUp") {
        e.preventDefault()
        setActiveIdx((i) => Math.max(0, i - 1))
      } else if (e.key === "Home") {
        e.preventDefault()
        setActiveIdx(0)
      } else if (e.key === "End") {
        e.preventDefault()
        setActiveIdx(Math.max(0, list.length - 1))
      } else if (e.key === "Enter" && list[activeIdx()]) {
        e.preventDefault()
        pickOption(list[activeIdx()])
      }
    }
    const onReposition = () => computePosition()
    document.addEventListener("pointerdown", onPointerDown, true)
    window.addEventListener("keydown", onKeyDown, true)
    window.addEventListener("resize", onReposition)
    window.addEventListener("scroll", onReposition, true)
    onCleanup(() => {
      document.removeEventListener("pointerdown", onPointerDown, true)
      window.removeEventListener("keydown", onKeyDown, true)
      window.removeEventListener("resize", onReposition)
      window.removeEventListener("scroll", onReposition, true)
    })
  })

  const renderIcon = () => {
    if (props.leadingIcon === "audio") {
      return (
        <svg class="sv-gselect__icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M11 5 6 9H2v6h4l5 4V5Z" />
          <path d="M15.54 8.46a5 5 0 0 1 0 7.07" />
          <path d="M19.07 4.93a10 10 0 0 1 0 14.14" />
        </svg>
      )
    }
    if (props.leadingIcon === "export") {
      return (
        <svg class="sv-gselect__icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="M21 15v4a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2v-4" />
          <polyline points="7 10 12 15 17 10" />
          <line x1="12" y1="15" x2="12" y2="3" />
        </svg>
      )
    }
    if (props.leadingIcon === "tone") {
      return (
        <svg class="sv-gselect__icon" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="m12 3-1.91 5.81a2 2 0 0 1-1.28 1.28L3 12l5.81 1.91a2 2 0 0 1 1.28 1.28L12 21l1.91-5.81a2 2 0 0 1 1.28-1.28L21 12l-5.81-1.91a2 2 0 0 1-1.28-1.28Z" />
        </svg>
      )
    }
    return null
  }

  return (
    <>
      <button
        ref={triggerRef}
        id={props.id}
        type="button"
        disabled={props.disabled}
        title={props.title}
        aria-label={props.ariaLabel}
        aria-haspopup="listbox"
        aria-expanded={open()}
        aria-controls={open() && props.id ? `${props.id}-listbox` : undefined}
        class={`sv-gselect ${
          props.size === "sm"
            ? "sv-gselect--sm"
            : props.size === "pill"
              ? "sv-gselect--pill"
              : "sv-gselect--md"
        } ${open() ? "is-open" : ""} ${props.class ?? ""}`}
        style={props.maxWidth ? { "max-width": props.maxWidth } : undefined}
        onClick={() => (open() ? closeMenu() : openMenu())}
        onKeyDown={(e) => {
          if (!open() && (e.key === "ArrowDown" || e.key === "ArrowUp" || e.key === " ")) {
            e.preventDefault()
            openMenu()
          }
        }}
      >
        <Show when={props.leadingIcon}>{renderIcon()}</Show>
        <Show when={!props.resetAfterSelect && selectedOption()?.dot}>
          {(dot) => (
            <span
              class={`sv-status-dot sv-gselect__dot ${
                dot() === "live" ? "is-live" : dot() === "ready" ? "is-ready" : ""
              }`}
            />
          )}
        </Show>
        <span class="sv-gselect__label" dir="auto">
          {displayLabel()}
        </span>
        <svg class="sv-gselect__chev" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.4" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
          <path d="m6 9 6 6 6-6" />
        </svg>
      </button>

      <Show when={open()}>
        <Portal>
          <div
            ref={menuRef}
            id={props.id ? `${props.id}-listbox` : undefined}
            class={`${glassClass("white", { still: true })} sv-gselect-menu`}
            style={menuStyle()}
            role="listbox"
            aria-label={props.ariaLabel}
            aria-activedescendant={
              props.id && filtered().length > 0 ? `${props.id}-opt-${activeIdx()}` : undefined
            }
          >
            <Show when={showSearch()}>
              <div class="sv-gselect-menu__search">
                <input
                  ref={searchRef}
                  type="search"
                  class="sv-gselect-menu__input"
                  aria-label={props.searchPlaceholder ?? "Filter options"}
                  placeholder={props.searchPlaceholder ?? "Filter..."}
                  value={query()}
                  onInput={(e) => {
                    setQuery(e.currentTarget.value)
                    setActiveIdx(0)
                  }}
                />
              </div>
            </Show>
            <div class="sv-gselect-menu__list">
              <For
                each={filtered()}
                fallback={
                  <div class="sv-gselect-menu__empty">
                    {props.emptyLabel ?? "No matches"}
                  </div>
                }
              >
                {(opt, i) => {
                  const isSelected = () => !props.resetAfterSelect && opt.value === props.value
                  const isActive = () => i() === activeIdx()
                  return (
                    <button
                      type="button"
                      id={props.id ? `${props.id}-opt-${i()}` : undefined}
                      role="option"
                      aria-selected={isSelected()}
                      disabled={opt.disabled}
                      class={`sv-gselect-opt ${isSelected() ? "is-selected" : ""} ${isActive() ? "is-active" : ""}`}
                      onMouseEnter={() => setActiveIdx(i())}
                      onClick={() => pickOption(opt)}
                    >
                      <Show when={opt.dot}>
                        {(dot) => (
                          <span
                            class={`sv-status-dot sv-gselect__dot ${
                              dot() === "live" ? "is-live" : dot() === "ready" ? "is-ready" : ""
                            }`}
                          />
                        )}
                      </Show>
                      <span class="sv-gselect-opt__body">
                        <span class="sv-gselect-opt__label" dir="auto">{opt.label}</span>
                        <Show when={opt.hint}>
                          <span class="sv-gselect-opt__hint" dir="auto">{opt.hint}</span>
                        </Show>
                      </span>
                      <Show when={isSelected()}>
                        <svg class="sv-gselect-opt__check" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
                          <polyline points="20 6 9 17 4 12" />
                        </svg>
                      </Show>
                    </button>
                  )
                }}
              </For>
            </div>
          </div>
        </Portal>
      </Show>
    </>
  )
}
