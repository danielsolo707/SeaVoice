import { createMemo, createSignal, For, onMount, Show } from "solid-js"
import { glassClass } from "@seavoice/sea-glass-kit"
import {
  daemon,
  type SearchHit,
  type SessionSpeaker,
  type SessionSummary,
} from "../lib/daemon.js"
import { parseSpeakerId, speakerColorSlot } from "../lib/speakers.js"

interface Props {
  t: (k: string) => string
  onToast: (msg: string) => void
}

function formatBytesShort(bytes?: number): string {
  if (!bytes || bytes <= 0) return "0 B"
  if (bytes < 1024) return `${bytes} B`
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`
}

function formatDuration(sec?: number): string {
  if (!sec || sec <= 0) return "0:00"
  const s = Math.round(sec)
  const h = Math.floor(s / 3600)
  const m = Math.floor((s % 3600) / 60)
  const r = s % 60
  if (h > 0) return `${h}:${String(m).padStart(2, "0")}:${String(r).padStart(2, "0")}`
  return `${m}:${String(r).padStart(2, "0")}`
}

export function SessionHistorySection(props: Props) {
  const [sessions, setSessions] = createSignal<SessionSummary[]>([])
  const [activeSessionId, setActiveSessionId] = createSignal<number | null>(null)
  const [selectedId, setSelectedId] = createSignal<number | null>(null)
  const [entries, setEntries] = createSignal<
    Array<{ id: number; ts: number; speaker: string; speaker_id?: number | null; lang: string; original: string; translation: string }>
  >([])
  const [speakers, setSpeakers] = createSignal<SessionSpeaker[]>([])
  const [speakerFilter, setSpeakerFilter] = createSignal<number | null>(null)
  const [filterText, setFilterText] = createSignal("")
  const [searchHits, setSearchHits] = createSignal<SearchHit[] | null>(null)
  const [busy, setBusy] = createSignal(false)
  const [renameMode, setRenameMode] = createSignal(false)
  const [renameDraft, setRenameDraft] = createSignal("")
  const [exportFmt, setExportFmt] = createSignal<"srt" | "vtt" | "ass" | "jsonl" | "txt" | "md">("srt")
  const [includeSpeakers, setIncludeSpeakers] = createSignal(true)
  const [mergeSource, setMergeSource] = createSignal<number | null>(null)
  const [confirmDeleteId, setConfirmDeleteId] = createSignal<number | null>(null)

  const refreshList = async (preserveSelected = true) => {
    const res = await daemon.sessions()
    if (!res?.sessions) return
    setSessions(res.sessions)
    setActiveSessionId(res.active_session_id ?? null)
    const cur = selectedId()
    if (!preserveSelected || (cur != null && !res.sessions.some((s) => s.id === cur))) {
      setSelectedId(null)
      setEntries([])
      setSpeakers([])
    }
  }

  const selectSession = async (id: number) => {
    setSelectedId(id)
    setSpeakerFilter(null)
    setRenameMode(false)
    setMergeSource(null)
    setConfirmDeleteId(null)
    const [eRes, sRes] = await Promise.all([daemon.sessionEntries(id), daemon.sessionSpeakers(id)])
    setEntries(eRes?.entries ?? [])
    setSpeakers(sRes?.speakers ?? [])
    const s = sessions().find((x) => x.id === id)
    if (s) setRenameDraft(s.title)
  }

  onMount(() => {
    void refreshList(true)
  })

  const filteredSessions = createMemo(() => {
    const q = filterText().trim().toLowerCase()
    if (!q) return sessions()
    return sessions().filter(
      (s) => s.title.toLowerCase().includes(q) || s.mode.toLowerCase().includes(q) || String(s.id).includes(q),
    )
  })

  const selectedSession = createMemo(() => sessions().find((s) => s.id === selectedId()) ?? null)
  const totalVoiceBytes = createMemo(() => sessions().reduce((acc, s) => acc + (s.voice_data_bytes ?? 0), 0))

  const visibleEntries = createMemo(() => {
    const sf = speakerFilter()
    if (sf == null) return entries()
    return entries().filter((e) => (e.speaker_id ?? parseSpeakerId(e.speaker)) === sf)
  })

  const speakerColorMap = createMemo(() => {
    const m = new Map<number, number>()
    for (const sp of speakers()) m.set(sp.speaker_id, sp.color_idx)
    return m
  })

  const runFtsSearch = async () => {
    const q = filterText().trim()
    if (!q) {
      setSearchHits(null)
      return
    }
    const res = await daemon.searchBm25(q)
    setSearchHits(res?.hits ?? [])
  }

  const saveRename = async () => {
    const s = selectedSession()
    const next = renameDraft().trim()
    if (!s || !next) return
    setBusy(true)
    try {
      const r = await daemon.renameSession(s.id, next)
      if (r.ok) {
        setRenameMode(false)
        await refreshList(true)
        props.onToast(props.t("sess_renamed"))
      } else {
        props.onToast(r.data?.error ?? "Rename failed")
      }
    } finally {
      setBusy(false)
    }
  }

  const deleteSelected = async (id: number) => {
    setBusy(true)
    try {
      const r = await daemon.deleteSession(id)
      if (r.ok) {
        setConfirmDeleteId(null)
        await refreshList(false)
        props.onToast(props.t("sess_deleted"))
      } else {
        props.onToast(r.data?.error ?? "Delete failed")
      }
    } finally {
      setBusy(false)
    }
  }

  const clearVoice = async (id: number) => {
    setBusy(true)
    try {
      const r = await daemon.clearSessionVoiceData(id)
      if (r.ok) {
        await refreshList(true)
        props.onToast(props.t("sess_voice_cleared"))
      }
    } finally {
      setBusy(false)
    }
  }

  const pruneEmpty = async () => {
    setBusy(true)
    try {
      const r = await daemon.pruneSessions({ empty_only: true })
      if (r.ok) {
        await refreshList(true)
        props.onToast(`${props.t("sess_pruned")}: ${r.data?.sessions_deleted ?? 0}`)
      }
    } finally {
      setBusy(false)
    }
  }

  const pruneOldVoice = async (days: number) => {
    setBusy(true)
    try {
      const r = await daemon.pruneSessions({ older_than_days: days, voice_only: true })
      if (r.ok) {
        await refreshList(true)
        props.onToast(`${props.t("sess_voice_cleared")} (${r.data?.prototypes_deleted ?? 0})`)
      }
    } finally {
      setBusy(false)
    }
  }

  const setSpeakerGender = async (speakerId: number, gender: "auto" | "female" | "male") => {
    const id = selectedId()
    if (id == null) return
    const r = await daemon.updateSessionSpeaker(id, speakerId, { gender_hint: gender })
    if (r.ok && r.data?.speakers) {
      setSpeakers(r.data.speakers)
      props.onToast(`${props.t("spk_prefix")} ${speakerId} → ${gender}`)
    }
  }

  const mergeSpeakerInto = async (fromId: number, intoId: number) => {
    const id = selectedId()
    if (id == null || fromId === intoId) return
    setBusy(true)
    try {
      const r = await daemon.mergeSessionSpeakers(id, fromId, intoId)
      if (r.ok) {
        setMergeSource(null)
        setSpeakerFilter(null)
        await selectSession(id)
        await refreshList(true)
        props.onToast(`${props.t("spk_merged")} ${fromId} → ${intoId}`)
      }
    } finally {
      setBusy(false)
    }
  }

  const doExport = async () => {
    const id = selectedId()
    if (id == null) return
    const fmt = exportFmt()
    const exp = await daemon.exportSession(id, fmt, includeSpeakers())
    if (!exp?.content) {
      props.onToast("Nothing to export")
      return
    }
    const blob = new Blob([exp.content], { type: "text/plain;charset=utf-8" })
    const url = URL.createObjectURL(blob)
    const a = document.createElement("a")
    a.href = url
    a.download = `seavoice-session-${id}.${fmt}`
    a.click()
    URL.revokeObjectURL(url)
    props.onToast(`Exported .${fmt}`)
  }

  return (
    <div class="sv-hex-stack">
      {/* Top toolbar: stats + search + prune */}
      <div class="sv-hex-section">
        <div class="sv-hex-section__head">
          <span class="sv-hex-label">{props.t("sess_sec_title")}</span>
          <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
            {sessions().length} {props.t("sess_count")} · {props.t("sess_voice_mem")}: {formatBytesShort(totalVoiceBytes())}
          </span>
        </div>

        <div class="sv-row" style={{ "flex-wrap": "wrap", gap: "8px" }}>
          <input
            type="search"
            class="sv-input sv-input--compact"
            style={{ flex: "1", "min-width": "180px" }}
            placeholder={props.t("sess_search_ph")}
            value={filterText()}
            onInput={(e) => {
              setFilterText(e.currentTarget.value)
              if (!e.currentTarget.value.trim()) setSearchHits(null)
            }}
            onKeyDown={(e) => {
              if (e.key === "Enter") void runFtsSearch()
            }}
          />
          <button
            type="button"
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void runFtsSearch()}
          >
            {props.t("sess_fts_btn")}
          </button>
          <button
            type="button"
            disabled={busy()}
            class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void pruneEmpty()}
          >
            {props.t("sess_prune_empty")}
          </button>
          <button
            type="button"
            disabled={busy()}
            class={`${glassClass("amber", { button: true, ripple: true })} g-btn g-btn--sm`}
            onClick={() => void pruneOldVoice(30)}
          >
            {props.t("sess_prune_voice_30d")}
          </button>
        </div>
      </div>

      {/* Optional FTS5 full-text hit strip */}
      <Show when={searchHits()}>
        {(hits) => (
          <div class="sv-group-card">
            <div class="sv-list-row sv-space">
              <strong style={{ "font-size": "12.5px" }}>
                {hits().length} {props.t("sess_fts_hits")}
              </strong>
              <button type="button" class="sv-link-btn" onClick={() => setSearchHits(null)}>
                {props.t("live_close")}
              </button>
            </div>
            <For each={hits().slice(0, 12)}>
              {(h) => (
                <div
                  class="sv-list-row sv-list-row--interactive"
                  onClick={() => {
                    setSearchHits(null)
                    void selectSession(h.entry.session_id)
                  }}
                >
                  <div class="sv-list-row__main">
                    <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                      #{h.entry.session_id} · {h.entry.lang.toUpperCase()}
                    </span>
                    <span class="sv-bidi" dir="auto" style={{ "font-size": "12.5px" }}>
                      {h.entry.translation || h.entry.original}
                    </span>
                  </div>
                </div>
              )}
            </For>
          </div>
        )}
      </Show>

      {/* Split Session List + Detail Preview */}
      <div class="sv-history-split">
        <div class="sv-group-card sv-history-list">
          <For
            each={filteredSessions()}
            fallback={
              <div class="sv-list-row">
                <span class="sv-muted">{props.t("live_history_none")}</span>
              </div>
            }
          >
            {(s) => {
              const isActive = () => activeSessionId() === s.id
              return (
                <div
                  class={`sv-list-row sv-list-row--interactive ${selectedId() === s.id ? "is-selected" : ""}`}
                  onClick={() => void selectSession(s.id)}
                >
                  <div class="sv-list-row__main">
                    <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                      <strong>
                        #{s.id} · {s.title}
                      </strong>
                      <Show when={isActive()}>
                        <span class="sv-mini-tag is-green">{props.t("sess_active")}</span>
                      </Show>
                      <Show when={(s.speaker_count ?? 0) > 0}>
                        <span class="sv-mini-tag">{s.speaker_count} spk</span>
                      </Show>
                    </div>
                    <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                      {s.entry_count} {props.t("live_history_lines")} · {formatDuration(s.duration_sec)} ·{" "}
                      {new Date(s.started * 1000).toLocaleString()}
                    </span>
                  </div>
                  <span class="sv-chevron">›</span>
                </div>
              )
            }}
          </For>
        </div>

        <div class="sv-picker-list sv-selectable">
          <Show
            when={selectedSession()}
            fallback={<p class="sv-muted">{props.t("live_history_pick")}</p>}
          >
            {(sess) => (
              <div class="sv-hex-stack" style={{ gap: "10px" }}>
                {/* Header + Rename + Delete */}
                <div class="sv-group-card">
                  <div class="sv-list-row" style={{ "flex-wrap": "wrap", gap: "8px" }}>
                    <Show
                      when={renameMode()}
                      fallback={
                        <div class="sv-list-row__main">
                          <strong>
                            #{sess().id} · {sess().title}
                          </strong>
                          <span class="sv-muted sv-mono" style={{ "font-size": "11px" }}>
                            {entries().length} {props.t("live_history_lines")} · {props.t("sess_voice_mem")}:{" "}
                            {formatBytesShort(sess().voice_data_bytes)}
                          </span>
                        </div>
                      }
                    >
                      <div class="sv-row" style={{ flex: "1", gap: "6px" }}>
                        <input
                          type="text"
                          class="sv-input sv-input--compact"
                          style={{ flex: "1" }}
                          value={renameDraft()}
                          onInput={(e) => setRenameDraft(e.currentTarget.value)}
                          onKeyDown={(e) => {
                            if (e.key === "Enter") void saveRename()
                            if (e.key === "Escape") setRenameMode(false)
                          }}
                        />
                        <button
                          type="button"
                          disabled={busy()}
                          class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void saveRename()}
                        >
                          Save
                        </button>
                      </div>
                    </Show>

                    <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                      <Show when={!renameMode()}>
                        <button
                          type="button"
                          class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => {
                            setRenameDraft(sess().title)
                            setRenameMode(true)
                          }}
                        >
                          {props.t("sess_rename")}
                        </button>
                      </Show>
                      <Show when={(sess().voice_data_bytes ?? 0) > 0}>
                        <button
                          type="button"
                          disabled={busy()}
                          class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void clearVoice(sess().id)}
                        >
                          {props.t("sess_clear_voice")}
                        </button>
                      </Show>
                      <Show
                        when={confirmDeleteId() === sess().id}
                        fallback={
                          <button
                            type="button"
                            disabled={busy() || activeSessionId() === sess().id}
                            class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                            title={activeSessionId() === sess().id ? props.t("sess_active_lock") : undefined}
                            onClick={() => setConfirmDeleteId(sess().id)}
                          >
                            {props.t("sess_delete")}
                          </button>
                        }
                      >
                        <button
                          type="button"
                          disabled={busy()}
                          class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => void deleteSelected(sess().id)}
                        >
                          {props.t("sess_confirm_del")}
                        </button>
                        <button
                          type="button"
                          class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          onClick={() => setConfirmDeleteId(null)}
                        >
                          {props.t("hub_cancel")}
                        </button>
                      </Show>
                    </div>
                  </div>

                  {/* Export row */}
                  <div class="sv-list-row" style={{ "flex-wrap": "wrap", gap: "8px" }}>
                    <div class="sv-row" style={{ gap: "6px" }}>
                      <select
                        class="sv-input sv-input--compact"
                        value={exportFmt()}
                        onChange={(e) => setExportFmt(e.currentTarget.value as typeof exportFmt extends () => infer T ? T : never)}
                      >
                        <option value="srt">SRT</option>
                        <option value="vtt">VTT</option>
                        <option value="ass">ASS</option>
                        <option value="jsonl">JSONL</option>
                        <option value="txt">TXT</option>
                        <option value="md">Markdown</option>
                      </select>
                      <label class="sv-row sv-muted" style={{ gap: "5px", "font-size": "12px", cursor: "pointer" }}>
                        <input
                          type="checkbox"
                          checked={includeSpeakers()}
                          onChange={(e) => setIncludeSpeakers(e.currentTarget.checked)}
                        />
                        {props.t("sess_export_spk")}
                      </label>
                    </div>
                    <button
                      type="button"
                      class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`}
                      onClick={() => void doExport()}
                    >
                      {props.t("live_export")}
                    </button>
                  </div>
                </div>

                {/* Per-session Speaker Chips (filter + Merge + optional Auto/Female/Male) */}
                <Show when={speakers().length > 0}>
                  <div class="sv-group-card">
                    <div class="sv-list-row" style={{ "flex-wrap": "wrap", gap: "6px" }}>
                      <button
                        type="button"
                        class={`${glassClass(speakerFilter() === null ? "mint" : "gray", { button: true, ripple: true })} g-btn g-btn--sm`}
                        onClick={() => setSpeakerFilter(null)}
                      >
                        {props.t("spk_all")}
                      </button>
                      <For each={speakers()}>
                        {(sp) => {
                          const slot = speakerColorSlot(sp.speaker_id, sp.color_idx)
                          return (
                            <div class="sv-row" style={{ gap: "4px" }}>
                              <button
                                type="button"
                                class={`${glassClass(speakerFilter() === sp.speaker_id ? slot.slot : "white", { button: true, ripple: true })} g-btn g-btn--sm`}
                                onClick={() => setSpeakerFilter(sp.speaker_id)}
                              >
                                <span
                                  style={{
                                    display: "inline-block",
                                    width: "7px",
                                    height: "7px",
                                    "border-radius": "50%",
                                    background: slot.accentVar,
                                    "margin-inline-end": "4px",
                                  }}
                                />
                                {props.t("spk_prefix")} {sp.speaker_id} ({sp.utterance_count})
                              </button>
                              <select
                                class="sv-input sv-input--compact"
                                style={{ padding: "2px 6px", "font-size": "11px" }}
                                value={sp.gender_hint || "auto"}
                                aria-label={`Pronoun hint for Speaker ${sp.speaker_id}`}
                                onChange={(e) =>
                                  void setSpeakerGender(sp.speaker_id, e.currentTarget.value as "auto" | "female" | "male")
                                }
                              >
                                <option value="auto">{props.t("spk_gender_auto")}</option>
                                <option value="female">{props.t("spk_gender_female")}</option>
                                <option value="male">{props.t("spk_gender_male")}</option>
                              </select>
                              <Show when={speakers().length > 1}>
                                <button
                                  type="button"
                                  class="sv-link-btn"
                                  style={{ "font-size": "11px" }}
                                  onClick={() => {
                                    if (mergeSource() === sp.speaker_id) {
                                      setMergeSource(null)
                                    } else if (mergeSource() != null) {
                                      void mergeSpeakerInto(mergeSource()!, sp.speaker_id)
                                    } else {
                                      setMergeSource(sp.speaker_id)
                                    }
                                  }}
                                >
                                  {mergeSource() === sp.speaker_id
                                    ? props.t("hub_cancel")
                                    : mergeSource() != null
                                      ? `${props.t("spk_merge_here")}`
                                      : props.t("spk_merge")}
                                </button>
                              </Show>
                            </div>
                          )
                        }}
                      </For>
                    </div>
                  </div>
                </Show>

                {/* Colored Transcript Preview */}
                <div class="sv-group-card">
                  <For
                    each={visibleEntries()}
                    fallback={
                      <div class="sv-list-row">
                        <span class="sv-muted">{props.t("live_history_none")}</span>
                      </div>
                    }
                  >
                    {(ln) => {
                      const sid = ln.speaker_id ?? parseSpeakerId(ln.speaker)
                      const accent = sid != null ? speakerColorSlot(sid, speakerColorMap().get(sid)).accentVar : "transparent"
                      return (
                        <div
                          class="sv-list-row"
                          style={{
                            "flex-direction": "column",
                            "align-items": "stretch",
                            gap: "3px",
                            "border-inline-start": sid != null ? `3px solid ${accent}` : undefined,
                          }}
                        >
                          <span class="sv-muted sv-bidi" dir="auto" style={{ "font-size": "11.5px" }}>
                            {sid != null ? `[${props.t("spk_prefix")} ${sid}] ` : ""}
                            [{ln.lang.toUpperCase()}] {ln.original}
                          </span>
                          <span class="sv-bidi" dir="auto" style={{ "font-weight": "700", "font-size": "13.5px" }}>
                            {ln.translation}
                          </span>
                        </div>
                      )
                    }}
                  </For>
                </div>
              </div>
            )}
          </Show>
        </div>
      </div>
    </div>
  )
}
