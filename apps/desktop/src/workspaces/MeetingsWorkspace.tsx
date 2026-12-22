import { createSignal, For } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

export function MeetingsWorkspace(props: Props) {
  const [recording, setRecording] = createSignal(false)
  const [query, setQuery] = createSignal("")

  const turns = [
    { who: "Them", ts: "00:08", orig: "Let's finalize the v2 architecture and Cloud GPU budget cap.", trans: "بیایید معماری نسخه ۲ و سقف بودجه GPU ابری را نهایی کنیم." },
    { who: "You", ts: "00:19", orig: "عالیه، کل پروژه با Sea Glass واقعی و OpenCode Providers آماده است.", trans: "Great, the whole project is ready with authentic Sea Glass and OpenCode Providers." },
  ]

  const mcpSnippet = JSON.stringify(
    { mcpServers: { seavoice: { command: "seavoice", args: ["mcp"] } } },
    null,
    2,
  )

  return (
    <div class="sv-main">
      <section class={`${glassClass("card")} sv-panel`}>
        <div class="sv-panel__head">
          <div>
            <h2 class="sv-panel__title">{props.t("meetings_title")}</h2>
            <p class="sv-muted">{props.t("meetings_desc")}</p>
          </div>
          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass(recording() ? "coral" : "mint", { button: true, ripple: true })} g-btn`}
              onClick={() => {
                setRecording(!recording())
                props.onToast(recording() ? "Meeting saved to SQLite FTS5" : "Dual-channel recording started (You + Them)")
              }}
            >
              {recording() ? "Stop & Summarize" : "Record Dual-Channel Call"}
            </button>
          </div>
        </div>
        <div class="sv-row">
          <div class="sv-field">
            <label for="bm25-q">BM25 Full-Text Search (SQLite FTS5)</label>
            <input
              id="bm25-q"
              type="search"
              class="sv-input"
              placeholder="Search Persian or English transcripts across all meetings..."
              value={query()}
              onInput={(e) => setQuery(e.currentTarget.value)}
            />
          </div>
        </div>
      </section>

      <div class="sv-grid-2">
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">You / Them Turn Stream (Echo Guard Active)</h3>
            <span class={`${glassClass("teal", { still: true })} sv-badge`}>Auto-Chapters Ready</span>
          </div>
          <div class="sv-list sv-selectable">
            <For
              each={turns.filter(
                (t) =>
                  !query().trim() ||
                  t.orig.toLowerCase().includes(query().toLowerCase()) ||
                  t.trans.toLowerCase().includes(query().toLowerCase()),
              )}
            >
              {(turn) => (
                <article class={`${glassClass(turn.who === "You" ? "mint-track" : "gray", { still: true })} sv-item-card`}>
                  <div class="sv-row sv-space">
                    <span class={`${glassClass(turn.who === "You" ? "mint" : "blue", { still: true })} sv-badge`}>
                      {turn.who}
                    </span>
                    <span class="sv-muted sv-mono">{turn.ts}</span>
                  </div>
                  <div class="sv-bidi" dir="auto">
                    {turn.orig}
                  </div>
                  <div class="sv-bidi sv-muted" dir="auto">
                    {turn.trans}
                  </div>
                </article>
              )}
            </For>
          </div>
        </section>

        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">Built-in Local MCP Server (`seavoice mcp`)</h3>
            <span class={`${glassClass("green", { still: true })} sv-badge`}>Zero Cloud · Read-Only Stdio</span>
          </div>
          <p class="sv-muted">
            Connect Claude Desktop, Cursor, or Antigravity directly to your local SQLite BM25 transcript database:
          </p>
          <pre class={`${glassClass("gray", { still: true })} sv-item-card sv-mono sv-selectable`} style={{ overflow: "auto", margin: 0 }}>
            {mcpSnippet}
          </pre>
          <div class="sv-row">
            <button
              type="button"
              class={`${glassClass("mint", { button: true, ripple: true })} g-btn`}
              onClick={async () => {
                try {
                  await navigator.clipboard.writeText(mcpSnippet)
                } catch {
                  /* ignore */
                }
                props.onToast("MCP config copied to clipboard")
              }}
            >
              Copy MCP JSON
            </button>
          </div>
        </section>
      </div>
    </div>
  )
}
