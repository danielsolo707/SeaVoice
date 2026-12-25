import { createEffect, onCleanup, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import { lockBodyScroll } from "../lib/scrollLock.js"
import { registerModalLayer } from "../lib/focusTrap.js"

export type StepState = "pending" | "loading" | "done" | "error"

export interface BootStep {
  id: string
  label: string
  detail: string
  state: StepState
}

interface Props {
  t: (k: string) => string
  steps: BootStep[]
  error?: string | null
  onSkip: () => void
  onRetry: () => void
}

export function StartupSplash(props: Props) {
  let cardRef: HTMLDivElement | undefined
  createEffect(() => {
    onCleanup(lockBodyScroll())
    onCleanup(registerModalLayer(() => cardRef, props.onSkip))
  })
  const completedCount = () => props.steps.filter((s) => s.state === "done").length
  const pct = () => Math.round((completedCount() / Math.max(1, props.steps.length)) * 100)

  return (
    <Portal>
    <div class="sv-splash-backdrop" role="status" aria-live="polite">
      <div ref={cardRef} class={`${glassClass("white", { still: true })} sv-splash-card`}>
        <div class="sv-splash-head">
          <div class={`${glassClass("mint", { still: true })} sv-splash-logo`} aria-hidden="true">
            SV
          </div>
          <div>
            <h2 class="sv-splash-title">{props.t("splash_title")}</h2>
            <p class="sv-muted">{props.t("splash_sub")}</p>
          </div>
        </div>

        <div class="sv-meter">
          <div class="sv-meter__fill" style={{ width: `${Math.max(14, pct())}%` }} />
        </div>

        <div class="sv-group-card">
          {props.steps.map((step) => (
            <div class="sv-list-row" style={{ padding: "10px 14px" }}>
              <div class="sv-list-row__main">
                <div class="sv-row" style={{ gap: "8px" }}>
                  <span
                    class={`sv-status-dot ${
                      step.state === "done"
                        ? "is-live"
                        : step.state === "loading"
                          ? "is-booting"
                          : step.state === "error"
                            ? "is-err"
                            : ""
                    }`}
                  />
                  <strong style={{ "font-size": "13.5px" }}>{step.label}</strong>
                </div>
                <span class="sv-muted" style={{ "font-size": "12px" }}>
                  {step.detail}
                </span>
              </div>
              <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                {step.state === "done"
                  ? "✓"
                  : step.state === "loading"
                    ? "..."
                    : step.state === "error"
                      ? "!"
                      : ""}
              </span>
            </div>
          ))}
        </div>

        <Show when={props.error}>
          {(err) => (
            <div class={`${glassClass("coral", { still: true })} sv-inline-error`}>
              <div class="sv-inline-error__body">
                <strong>{props.t("splash_warn")}</strong>
                <p class="sv-muted sv-mono" style={{ margin: "3px 0 0", "word-break": "break-word" }}>
                  {err()}
                </p>
              </div>
            </div>
          )}
        </Show>

        <div class="sv-row sv-space">
          <button
            type="button"
            class={
              props.error
                ? `${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`
                : "sv-link-btn"
            }
            onClick={props.onSkip}
          >
            {props.t("splash_skip")}
          </button>
          <Show when={props.error}>
            <button
              type="button"
              class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={props.onRetry}
            >
              {props.t("splash_retry")}
            </button>
          </Show>
        </div>
      </div>
    </div>
    </Portal>
  )
}
