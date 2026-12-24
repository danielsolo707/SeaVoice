import "@seavoice/sea-glass-kit/sea-glass.css"
import "@seavoice/sea-glass-kit/sea-glass-components.css"
import "@seavoice/sea-glass-kit/rtl.css"
import "./styles/app.css"

import { ErrorBoundary } from "solid-js"
import { render } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import { App } from "./App.js"

const root = document.getElementById("root")
if (root) {
  render(
    () => (
      <ErrorBoundary
        fallback={(err, reset) => (
          <div class="sv-shell" style={{ display: "grid", "place-items": "center" }}>
            <div class={`${glassClass("white", { still: true })} sv-splash-card`} role="alert">
              <div class="sv-splash-head">
                <div class={`${glassClass("coral", { still: true })} sv-splash-logo`} aria-hidden="true">
                  !
                </div>
                <div>
                  <h2 class="sv-splash-title">SeaVoice recovered from a UI error</h2>
                  <p class="sv-muted">Your engine and transcripts are safe. Press Recover to continue.</p>
                </div>
              </div>
              <pre class="sv-muted sv-mono" dir="ltr" style={{ "white-space": "pre-wrap", "word-break": "break-word", margin: 0 }}>
                {err instanceof Error ? err.message : String(err)}
              </pre>
              <div class="sv-row" style={{ "justify-content": "flex-end", gap: "8px" }}>
                <button
                  type="button"
                  class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => window.location.reload()}
                >
                  Reload Window
                </button>
                <button
                  type="button"
                  class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                  onClick={() => reset()}
                >
                  Recover
                </button>
              </div>
            </div>
          </div>
        )}
      >
        <App />
      </ErrorBoundary>
    ),
    root,
  )
}
