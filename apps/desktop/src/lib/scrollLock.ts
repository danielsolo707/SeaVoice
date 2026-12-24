/**
 * Refcounted scroll lock for modal layers.
 *
 * Nested modals (e.g. ProviderConnectDialog -> CloudModelPickerModal) share one
 * lock so closing the inner dialog never unlocks the page for the outer one.
 *
 * Usage inside a Solid effect/mount body:
 *   onCleanup(lockBodyScroll())
 * Register `onCleanup` synchronously (never after an `await`).
 */

let lockCount = 0
let releaseLock: (() => void) | null = null

function padForScrollbar(el: HTMLElement, width: number): string {
  const prevInline = el.style.paddingRight
  const computed = window.getComputedStyle(el).paddingRight || "0px"
  el.style.paddingRight = `calc(${computed} + ${width}px)`
  return prevInline
}

function acquire(): () => void {
  const html = document.documentElement
  const body = document.body
  const prevHtmlOverflow = html.style.overflow
  const prevBodyOverflow = body.style.overflow
  const prevHtmlPad = html.style.paddingRight
  const prevBodyPad = body.style.paddingRight

  // Compensate for the disappearing classic Windows scrollbar so the layout
  // underneath the modal does not jump sideways.
  const scrollbarWidth = Math.max(0, window.innerWidth - html.clientWidth)
  let nextHtmlPad = prevHtmlPad
  let nextBodyPad = prevBodyPad
  if (scrollbarWidth > 0) {
    nextHtmlPad = padForScrollbar(html, scrollbarWidth)
    nextBodyPad = padForScrollbar(body, scrollbarWidth)
  }

  html.style.overflow = "hidden"
  body.style.overflow = "hidden"

  let released = false
  return () => {
    if (released) return
    released = true
    html.style.overflow = prevHtmlOverflow
    body.style.overflow = prevBodyOverflow
    html.style.paddingRight = nextHtmlPad
    body.style.paddingRight = nextBodyPad
  }
}

export function lockBodyScroll(): () => void {
  lockCount += 1
  if (lockCount === 1 && typeof document !== "undefined") {
    releaseLock = acquire()
  }
  let unlocked = false
  return () => {
    if (unlocked) return
    unlocked = true
    lockCount = Math.max(0, lockCount - 1)
    if (lockCount === 0 && releaseLock) {
      releaseLock()
      releaseLock = null
    }
  }
}
