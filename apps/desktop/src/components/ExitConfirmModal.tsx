import { createMemo, For, onCleanup, onMount, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import type { ShutdownSummary } from "../lib/daemon.js"
import { lockBodyScroll } from "../lib/scrollLock.js"

interface Props {
  t: (k: string) => string
  summary: ShutdownSummary | null
  busy: boolean
  onCancel: () => void
  onConfirm: () => void
}

export function ExitConfirmModal(props: Props) {
  onMount(() => {
    onCleanup(lockBodyScroll())
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && !props.busy) {
        e.preventDefault()
        e.stopImmediatePropagation()
        props.onCancel()
      }
    }
    window.addEventListener("keydown", onKey, true)
    onCleanup(() => window.removeEventListener("keydown", onKey, true))
  })

  const items = createMemo(() => {
    const s = props.summary
    const list: string[] = [props.t("exit_item_daemon")]
    if (!s) return list
    if (s.listening) list.push(props.t("exit_item_capture"))
    if (s.overlay_visible) list.push(props.t("exit_item_overlay"))
    if (s.active_downloads > 0) {
      list.push(`${props.t("exit_item_downloads")} (${s.active_downloads})`)
    }
    if (s.asr_model) {
      list.push(`${props.t("exit_item_asr")}: ${s.asr_model}`)
    } else if (s.vad_loaded) {
      list.push(props.t("exit_item_vad"))
    }
    if (s.llama_server_running) list.push(props.t("exit_item_llama"))
    if (s.lmstudio_model_loaded_by_us) {
      list.push(`${props.t("exit_item_lms_model")}: ${s.lmstudio_model_loaded_by_us}`)
    }
    if (s.lmstudio_server_started_by_us) list.push(props.t("exit_item_lms_server"))
    return list
  })

  return (
    <Portal>
      <div
        class="sv-splash-backdrop sv-splash-backdrop--top"
        role="alertdialog"
        aria-modal="true"
        aria-labelledby="sv-exit-title"
        onClick={(e) => {
          if (e.target === e.currentTarget && !props.busy) props.onCancel()
        }}
      >
        <div class={`${glassClass("white", { still: true })} sv-splash-card`}>
          <div class="sv-splash-head">
            <div class={`${glassClass("coral", { still: true })} sv-splash-logo`} aria-hidden="true">
              ⏻
            </div>
            <div>
              <h2 id="sv-exit-title" class="sv-splash-title">
                {props.t("exit_title")}
              </h2>
              <p class="sv-muted">{props.t("exit_desc")}</p>
            </div>
          </div>

          <div class="sv-group-card">
            <For each={items()}>
              {(label) => (
                <div class="sv-list-row" style={{ padding: "8px 14px" }}>
                  <div class="sv-row" style={{ gap: "8px" }}>
                    <span class={`sv-status-dot ${props.busy ? "is-booting" : "is-err"}`} />
                    <span style={{ "font-size": "12.5px", "font-weight": "600" }}>{label}</span>
                  </div>
                </div>
              )}
            </For>
          </div>

          <Show when={props.busy}>
            <p class="sv-muted" style={{ margin: 0, "font-size": "12px" }}>
              {props.t("exit_closing")}
            </p>
          </Show>

          <div class="sv-row" style={{ "justify-content": "flex-end", gap: "8px" }}>
            <button
              type="button"
              disabled={props.busy}
              class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={props.onCancel}
            >
              {props.t("exit_cancel")}
            </button>
            <button
              type="button"
              disabled={props.busy}
              class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={props.onConfirm}
            >
              {props.busy ? props.t("exit_closing_btn") : props.t("exit_confirm")}
            </button>
          </div>
        </div>
      </div>
    </Portal>
  )
}
