/**
 * Shared LIFO modal stack + keyboard focus trap & return-focus utility.
 * Ensures Escape closes only the topmost open modal and Tab cycles strictly inside it.
 */

interface StackEntry {
  container: () => HTMLElement | undefined
  onEscape: () => void
  prevFocus: HTMLElement | null
}

const modalStack: StackEntry[] = []
let listenerAttached = false

const FOCUSABLE_SELECTOR = [
  "a[href]",
  "button:not([disabled])",
  "input:not([disabled])",
  "select:not([disabled])",
  "textarea:not([disabled])",
  '[tabindex]:not([tabindex="-1"])',
].join(", ")

function getFocusable(root: HTMLElement): HTMLElement[] {
  return Array.from(root.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR)).filter(
    (el) => el.offsetParent !== null || el.getClientRects().length > 0,
  )
}

function handleGlobalKeyDown(e: KeyboardEvent) {
  if (modalStack.length === 0) return
  const top = modalStack[modalStack.length - 1]
  if (e.key === "Escape") {
    // Let an open GlassSelect dropdown consume Escape before closing the modal.
    if (document.querySelector(".sv-gselect-menu")) return
    e.preventDefault()
    e.stopImmediatePropagation()
    top.onEscape()
    return
  }
  if (e.key === "Tab") {
    const root = top.container()
    if (!root) return
    const items = getFocusable(root)
    if (items.length === 0) {
      e.preventDefault()
      return
    }
    const first = items[0]
    const last = items[items.length - 1]
    const active = document.activeElement as HTMLElement | null
    if (!active || !root.contains(active)) {
      e.preventDefault()
      ;(e.shiftKey ? last : first).focus()
      return
    }
    if (e.shiftKey && active === first) {
      e.preventDefault()
      last.focus()
    } else if (!e.shiftKey && active === last) {
      e.preventDefault()
      first.focus()
    }
  }
}

export function registerModalLayer(
  container: () => HTMLElement | undefined,
  onEscape: () => void,
): () => void {
  const prevFocus =
    typeof document !== "undefined" ? (document.activeElement as HTMLElement | null) : null
  const entry: StackEntry = { container, onEscape, prevFocus }
  modalStack.push(entry)
  if (!listenerAttached && typeof window !== "undefined") {
    window.addEventListener("keydown", handleGlobalKeyDown, true)
    listenerAttached = true
  }
  requestAnimationFrame(() => {
    const root = container()
    if (!root) return
    const active = document.activeElement as HTMLElement | null
    if (active && root.contains(active)) return
    const items = getFocusable(root)
    items[0]?.focus()
  })
  return () => {
    const idx = modalStack.indexOf(entry)
    if (idx >= 0) modalStack.splice(idx, 1)
    if (modalStack.length === 0 && listenerAttached && typeof window !== "undefined") {
      window.removeEventListener("keydown", handleGlobalKeyDown, true)
      listenerAttached = false
    }
    if (entry.prevFocus && typeof document !== "undefined" && document.contains(entry.prevFocus)) {
      entry.prevFocus.focus()
    }
  }
}
