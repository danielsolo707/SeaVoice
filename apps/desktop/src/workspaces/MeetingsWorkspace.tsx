import { createSignal, For, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon, type SearchHit, type SessionSummary } from "../lib/daemon.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

export function MeetingsWorkspace(props: Props) {
  const [recording, setRecording] = createSignal(false)
  const [query, setQuery] = createSignal("")
  const [sessions, setSessions] = createSignal<SessionSummary[]>([])
  const [hits, setHits] = createSignal<SearchHit[]>([])
  const [exported, setExported] = createSignal("")
  const [summaryText, setSummaryText] = createSignal("")
  const [summarizing, setSummarizing] = createSignal(false)

  const refreshSessions = async () => {
    const res = await daemon.sessions()
    if (res?.sessions) setSessions(res.sessions)
  }

  onMount(() => {
    void refreshSessions()
  })

  const runSearch = async (q: string) => {
    setQuery(q)
    if (!q.trim()) {
      setHits([])
      return
    }
    const res = await daemon.searchBm25(q)
    if (res?.hits) setHits(res.hits)
  }

  const toggleCallRecord = async () => {
    if (recording()) {
      await daemon.liveStop()
      setRecording(false)
      await refreshSessions()
      props.onToast("Dual-channel meeting saved to SQLite FTS5")
    } else {
      const res = await daemon.liveStart({ include_mic: true, mode: "meetings" })
      setRecording(Boolean(res.data?.running))
      props.onToast(res.data?.running ? "Recording dual-channel call (You + Them)" : "Start daemon to record WASAPI audio")
    }
  }

  const exportOne = async (sid: number, fmt: "srt" | "md") => {
    const res = await daemon.exportSession(sid, fmt)
    if (res?.content) {
      setExported(res.content)
      try {
        await navigator.clipboard.writeText(res.content)
      } catch {
        /* ignore */
      }
      props.onToast(`Exported session #${sid} as ${fmt.toUpperCase()} & copied to clipboard`)
    }
  }

  const summarizeSession = async (sid: number) => {
    setSummarizing(true)
    try {
      const res = await daemon.meetingsSummarize(sid)
      if (res.ok && res.data?.ok && res.data.summary) {
        setSummaryText(res.data.summary)
        await refreshSessions()
        props.onToast(`Generated chapters & summary for Session #${sid} (${res.data.source ?? "ok"})`)
      } else {
        props.onToast(res.data?.error ?? "Start SeaVoice daemon to generate meeting chapters")
      }
    } finally {
      setSummarizing(false)
    }
  }

  const mcpSnippet = JSON.stringify({ mcpServers: { seavoice: { command: "seavoice", args: ["mcp"] } } }, null, 2)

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
              onClick={toggleCallRecord}
            >
              {recording() ? props.t("meetings_stop_rec") : props.t("meetings_start_rec")}
            </button>
          </div>
        </div>
        <div class="sv-row">
          <div class="sv-field">
            <label for="bm25-q">{props.t("meetings_search_label")}</label>
            <input
              id="bm25-q"
              type="search"
              class="sv-input"
              placeholder="Search Persian or English transcripts across all saved sessions..."
              value={query()}
              onInput={(e) => void runSearch(e.currentTarget.value)}
            />
          </div>
        </div>
      </section>

      <div class="sv-grid-2">
        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">
              {hits().length > 0 ? `BM25 Search Results (${hits().length})` : `Recorded Sessions (${sessions().length})`}
            </h3>
            <button
              type="button"
              class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
              onClick={refreshSessions}
            >
              Refresh
            </button>
          </div>

          <Show when={hits().length > 0}>
            <div class="sv-list sv-selectable">
              <For each={hits()}>
                {(h) => (
                  <article class={`${glassClass("mint-track", { still: true })} sv-item-card`}>
                    <div class="sv-row sv-space">
                      <span class={`${glassClass("mint", { still: true })} sv-badge`}>
                        Session #{h.entry.session_id} · {h.entry.speaker}
                      </span>
                      <span class="sv-muted sv-mono">BM25 {h.rank.toFixed(2)}</span>
                    </div>
                    <div class="sv-bidi" dir="auto">{h.entry.original}</div>
                    <div class="sv-bidi sv-muted" dir="auto">{h.entry.translation}</div>
                  </article>
                )}
              </For>
            </div>
          </Show>

          <Show when={hits().length === 0}>
            <div class="sv-list">
              <For
                each={sessions()}
                fallback={<p class="sv-muted">No recorded SQLite sessions yet — push a test cue in Live or start recording!</p>}
              >
                {(s) => (
                  <article class={`${glassClass("gray", { still: true })} sv-item-card`}>
                    <div class="sv-row sv-space">
                      <strong>#{s.id} · {s.title || s.mode}</strong>
                      <span class={`${glassClass("teal", { still: true })} sv-badge`}>{s.entry_count} lines</span>
                    </div>
                    <div class="sv-row">
                      <button
                        type="button"
                        class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => exportOne(s.id, "srt")}
                      >
                        {props.t("meetings_export_srt")}
                      </button>
                      <button
                        type="button"
                        class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => exportOne(s.id, "md")}
                      >
                        {props.t("meetings_export_md")}
                      </button>
                      <button
                        type="button"
                        disabled={summarizing()}
                        class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => summarizeSession(s.id)}
                      >
                        {summarizing() ? "..." : props.t("meetings_ai_summary")}
                      </button>
                    </div>
                  </article>
                )}
              </For>
            </div>
          </Show>

          <Show when={summaryText()}>
            <article class={`${glassClass("mint-track", { still: true })} sv-item-card sv-selectable`}>
              <strong>AI Chapters & Action Items (Saved to SQLite)</strong>
              <pre class="sv-bidi" dir="auto" style={{ "white-space": "pre-wrap", margin: "6px 0 0 0", "font-family": "inherit" }}>
                {summaryText()}
              </pre>
            </article>
          </Show>

          <Show when={exported()}>
            <pre class={`${glassClass("gray", { still: true })} sv-item-card sv-mono sv-selectable`} style={{ "max-height": "180px", overflow: "auto", margin: 0 }}>
              {exported()}
            </pre>
          </Show>
        </section>

        <section class={`${glassClass("white")} sv-panel`}>
          <div class="sv-panel__head">
            <h3 class="sv-panel__title">{props.t("meetings_mcp_title")}</h3>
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
              {props.t("meetings_copy_mcp")}
            </button>
          </div>
        </section>
      </div>
    </div>
  )
}
