import { createEffect, createSignal, For, onCleanup, Show } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import { daemon, type AccountSummary, type CustomModelDef, type CustomProviderDef } from "../../lib/daemon.js"
import { lockBodyScroll } from "../../lib/scrollLock.js"
import { registerModalLayer } from "../../lib/focusTrap.js"
import { GlassSelect } from "../GlassSelect.js"

interface Props {
  open: boolean
  editing: CustomProviderDef | null
  t: (k: string) => string
  onClose: () => void
  onSaved: (p: CustomProviderDef) => void
  onToast: (msg: string) => void
}

function responseError(data: unknown, fallback: string): string {
  if (data && typeof data === "object") {
    const raw = (data as { error?: unknown }).error
    if (typeof raw === "string" && raw.trim()) return raw
    if (raw && typeof raw === "object") {
      const msg = (raw as { message?: unknown }).message
      if (typeof msg === "string" && msg.trim()) return msg
    }
  }
  return fallback
}

const pickActiveAccount = (accounts: AccountSummary[]): AccountSummary | null =>
  accounts.find((a) => a.active) ?? accounts[0] ?? null

const normalizeBase = (value: string | null | undefined) => {
  const raw = (value ?? "").trim()
  if (!raw) return ""
  try {
    // URL lowercases scheme/host while preserving path case, and drops default ports.
    return new URL(raw).toString().replace(/\/+$/, "")
  } catch {
    return raw.replace(/\/+$/, "")
  }
}

export function CustomProviderModal(props: Props) {
  const [name, setName] = createSignal("")
  const [protocol, setProtocol] = createSignal("chat-completions")
  const [baseUrl, setBaseUrl] = createSignal("http://127.0.0.1:8000/v1")
  const [authMode, setAuthMode] = createSignal("bearer")
  const [apiKey, setApiKey] = createSignal("")
  const [extraHeadersText, setExtraHeadersText] = createSignal("")
  const [extraBodyText, setExtraBodyText] = createSignal("")
  const [models, setModels] = createSignal<CustomModelDef[]>([])
  const [newModelId, setNewModelId] = createSignal("")
  const [busy, setBusy] = createSignal(false)
  const [fetching, setFetching] = createSignal(false)
  const [deleting, setDeleting] = createSignal(false)
  const [confirmDelete, setConfirmDelete] = createSignal(false)
  const [existingAccount, setExistingAccount] = createSignal<AccountSummary | null>(null)
  const [error, setError] = createSignal<string | null>(null)
  let accountSeq = 0
  let createdProviderId: string | null = null
  let cardRef: HTMLDivElement | undefined

  createEffect(() => {
    if (!props.open) {
      accountSeq++
      return
    }
    const ed = props.editing
    setName(ed?.name ?? "")
    setProtocol(ed?.protocol ?? "chat-completions")
    setBaseUrl(ed?.base_url ?? "http://127.0.0.1:8000/v1")
    setAuthMode(ed?.auth_header_mode ?? "bearer")
    setApiKey("")
    setExtraHeadersText(
      ed ? Object.entries(ed.extra_headers ?? {}).map(([k, v]) => `${k}: ${v}`).join("\n") : "",
    )
    setExtraBodyText(ed?.extra_body && Object.keys(ed.extra_body).length ? JSON.stringify(ed.extra_body, null, 2) : "")
    setModels(ed?.models ? [...ed.models] : [])
    setNewModelId("")
    setError(null)
    setConfirmDelete(false)
    setExistingAccount(null)
    createdProviderId = null
    if (ed?.id) {
      const seq = ++accountSeq
      void daemon.vaultV2List(ed.id).then((res) => {
        if (seq !== accountSeq) return
        if (res?.ok) {
          setExistingAccount(pickActiveAccount(res.accounts ?? []))
        }
      })
    }
  })

  const parseHeaders = () => {
    const out: Record<string, string> = {}
    for (const line of extraHeadersText().split(/\r?\n/)) {
      const idx = line.indexOf(":")
      if (idx <= 0) continue
      const k = line.slice(0, idx).trim()
      const v = line.slice(idx + 1).trim()
      if (k && v) out[k] = v
    }
    return out
  }

  const parseExtraBody = (): Record<string, unknown> | null => {
    const raw = extraBodyText().trim()
    if (!raw) return {}
    try {
      const parsed = JSON.parse(raw)
      if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
        setError("Extra request body must be a JSON object")
        return null
      }
      return parsed as Record<string, unknown>
    } catch {
      setError("Extra request body is not valid JSON")
      return null
    }
  }

  const fetchModels = async () => {
    if (fetching() || busy() || deleting()) return
    const currentBase = baseUrl().trim()
    if (!currentBase) {
      setError("Base URL is required to fetch models")
      return
    }
    const editing = props.editing
    const key = apiKey().trim()
    const baseChanged = Boolean(editing && normalizeBase(editing.base_url) !== normalizeBase(currentBase))
    if (editing && baseChanged && !key) {
      setError("Base URL changed — enter the API key to fetch models from the new URL, or restore the saved Base URL.")
      return
    }
    setFetching(true)
    setError(null)
    try {
      // Probe with the explicit key when creating or when the URL changed; never reuse a stored
      // key against a different base_url. Unchanged saved providers can use their saved key.
      const probe = !editing || baseChanged
      const r = await daemon.providerDiscoverModels({
        provider_id: probe ? "custom-probe" : editing!.id,
        ...(probe ? { base_url: currentBase } : {}),
        ...(key ? { api_key: key } : {}),
        auth_header_mode: authMode(),
        extra_headers: parseHeaders(),
      })
      if (r.ok && r.data?.ok && r.data.models) {
        const discovered: CustomModelDef[] = r.data.models.map((m) => ({
          id: m.id,
          name: m.name,
          model_type: m.model_type || "chat",
          context_limit: m.limit?.context || undefined,
          output_limit: m.limit?.output || undefined,
          input_cost_per_million: m.cost?.input ?? undefined,
          output_cost_per_million: m.cost?.output ?? undefined,
          temperature: m.temperature ?? true,
        }))
        setModels(discovered)
        props.onToast(`Discovered ${discovered.length} models from /models`)
      } else {
        setError(responseError(r.data, "Failed to fetch /models"))
      }
    } catch {
      setError("Failed to fetch /models")
    } finally {
      setFetching(false)
    }
  }

  const save = async () => {
    if (!name().trim() || !baseUrl().trim()) {
      setError("Name and Base URL are required")
      return
    }
    const extraBody = parseExtraBody()
    if (!extraBody) return
    setBusy(true)
    setError(null)
    try {
      const existingId = props.editing?.id || createdProviderId || undefined
      const def = {
        id: existingId ?? "",
        name: name().trim(),
        protocol: protocol(),
        base_url: baseUrl().trim(),
        auth_header_mode: authMode(),
        extra_headers: parseHeaders(),
        extra_body: extraBody,
        models: models(),
      }
      const res = existingId
        ? await daemon.customProviderUpdate(existingId, def)
        : await daemon.customProviderCreate(def)
      if (!res.ok || !res.data?.ok || !res.data.provider) {
        setError(responseError(res.data, "Failed to save custom provider"))
        return
      }
      const saved = res.data.provider
      createdProviderId = saved.id
      const key = apiKey().trim()

      if (existingId) {
        let account = existingAccount()
        if (!account) {
          const list = await daemon.vaultV2List(saved.id)
          if (!list?.ok) {
            setError("Saved provider, but could not load its saved API key accounts. Try saving again.")
            return
          }
          account = pickActiveAccount(list.accounts ?? [])
          setExistingAccount(account)
        }
        if (account) {
          const headerPatch: Record<string, string> = { ...saved.extra_headers }
          for (const k of account.extra_header_keys ?? []) {
            if (!(k in headerPatch)) headerPatch[k] = ""
          }
          const vaultRes = await daemon.vaultV2Upsert({
            id: account.id,
            provider_id: saved.id,
            label: account.label || "Default",
            auth_kind: account.auth_kind,
            ...(key ? { api_key: key } : {}),
            base_url: saved.base_url,
            auth_header_mode: saved.auth_header_mode,
            ...(Object.keys(headerPatch).length > 0 ? { extra_headers: headerPatch } : {}),
            activate: true,
          })
          if (!vaultRes.ok || !vaultRes.data?.ok) {
            setError(responseError(vaultRes.data, "Saved provider, but failed to update its API key account"))
            return
          }
        } else if (key) {
          const vaultRes = await daemon.vaultV2Upsert({
            provider_id: saved.id,
            label: "Default",
            api_key: key,
            base_url: saved.base_url,
            auth_header_mode: saved.auth_header_mode,
            ...(Object.keys(saved.extra_headers).length > 0 ? { extra_headers: saved.extra_headers } : {}),
            activate: true,
          })
          if (!vaultRes.ok || !vaultRes.data?.ok) {
            setError(responseError(vaultRes.data, "Saved provider, but failed to store its API key"))
            return
          }
          setExistingAccount(vaultRes.data.account ?? null)
        }
      } else if (key) {
        const vaultRes = await daemon.vaultV2Upsert({
          provider_id: saved.id,
          label: "Default",
          api_key: key,
          base_url: saved.base_url,
          auth_header_mode: saved.auth_header_mode,
          ...(Object.keys(saved.extra_headers).length > 0 ? { extra_headers: saved.extra_headers } : {}),
          activate: true,
        })
        if (!vaultRes.ok || !vaultRes.data?.ok) {
          setError(responseError(vaultRes.data, "Saved provider, but failed to store its API key"))
          return
        }
        setExistingAccount(vaultRes.data.account ?? null)
      }
      props.onSaved(saved)
      props.onClose()
      props.onToast(`Saved custom provider "${saved.name}"`)
    } catch {
      setError("Failed to save custom provider")
    } finally {
      setBusy(false)
    }
  }

  const deleteProvider = async (ed: CustomProviderDef) => {
    setDeleting(true)
    setError(null)
    try {
      const res = await daemon.customProviderDelete(ed.id)
      if (!res.ok || !res.data?.ok || !res.data.removed) {
        setError(
          responseError(
            res.data,
            res.data?.ok && res.data.removed === false
              ? "Provider was not found — it may already have been deleted."
              : "Failed to delete custom provider",
          ),
        )
        setConfirmDelete(false)
        return
      }
      props.onSaved(ed)
      props.onClose()
      props.onToast(`Deleted custom provider "${ed.name}"`)
    } catch {
      setError("Failed to delete custom provider")
      setConfirmDelete(false)
    } finally {
      setDeleting(false)
    }
  }

  createEffect(() => {
    if (!props.open) return
    onCleanup(lockBodyScroll())
    onCleanup(registerModalLayer(() => cardRef, () => props.onClose()))
  })

  return (
    <Show when={props.open}>
      <Portal>
        <div
          class="sv-modal-backdrop"
          onClick={(e) => {
            if (e.target === e.currentTarget) props.onClose()
          }}
        >
          <div ref={cardRef} class={`${glassClass("white", { still: true })} sv-pmodal sv-pmodal--wide`} role="dialog" aria-modal="true" aria-label={props.t("cp_aria")}>
            <div class="sv-pmodal__head">
              <h3 class="sv-panel__title" style={{ margin: 0 }}>
                {props.editing ? `${props.t("cp_edit_prefix")} ${props.editing.name}` : props.t("cp_add_title")}
              </h3>
              <button type="button" class="sv-banner-close" aria-label={props.t("set_close")} onClick={props.onClose}>
                <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                  <path d="M18 6 6 18M6 6l12 12" />
                </svg>
              </button>
            </div>
            <div class="sv-pmodal__body">
              <div class="sv-pmodal__grid">
                <div class="sv-field">
                  <label for="cp-name">{props.t("cp_display_name")}</label>
                  <input id="cp-name" class="sv-input" placeholder={props.t("cp_name_ph")} value={name()} onInput={(e) => setName(e.currentTarget.value)} />
                </div>
                <div class="sv-field">
                  <label for="cp-proto">{props.t("cp_protocol")}</label>
                  <GlassSelect
                    id="cp-proto"
                    ariaLabel={props.t("cp_protocol")}
                    size="md"
                    value={protocol()}
                    options={[
                      { value: "chat-completions", label: "OpenAI Chat Completions" },
                      { value: "responses", label: "OpenAI Responses API" },
                      { value: "messages", label: "Anthropic Messages API" },
                      { value: "generate-content", label: "Google Gemini Native" },
                      { value: "transcriptions", label: "Audio Transcriptions (ASR)" },
                    ]}
                    onChange={(v) => setProtocol(v)}
                  />
                </div>
                <div class="sv-field">
                  <label for="cp-url">{props.t("cp_base_url")}</label>
                  <input id="cp-url" dir="ltr" class="sv-input sv-mono" placeholder="http://127.0.0.1:8000/v1" value={baseUrl()} onInput={(e) => setBaseUrl(e.currentTarget.value)} />
                </div>
                <div class="sv-field">
                  <label for="cp-auth">{props.t("cp_auth_mode")}</label>
                  <GlassSelect
                    id="cp-auth"
                    ariaLabel={props.t("cp_auth_mode")}
                    size="md"
                    value={authMode()}
                    options={[
                      { value: "bearer", label: "Authorization: Bearer" },
                      { value: "x-api-key", label: "x-api-key" },
                      { value: "api-key", label: "api-key" },
                      { value: "token", label: "Authorization: Token" },
                      { value: "none", label: "None (local keyless)" },
                    ]}
                    onChange={(v) => setAuthMode(v)}
                  />
                </div>
              </div>
              <div class="sv-field">
                <label for="cp-key">{props.t("cp_api_key")}</label>
                <input id="cp-key" dir="ltr" type="password" class="sv-input sv-mono" placeholder={props.editing ? props.t("cp_keep_key_ph") : "sk-..."} value={apiKey()} onInput={(e) => setApiKey(e.currentTarget.value)} />
              </div>
              <div class="sv-field">
                <label for="cp-hdrs">{props.t("cp_extra_headers")}</label>
                <textarea id="cp-hdrs" dir="ltr" rows={2} class="sv-input sv-mono" placeholder="X-Custom-Header: value" value={extraHeadersText()} onInput={(e) => setExtraHeadersText(e.currentTarget.value)} />
              </div>
              <div class="sv-field">
                <label for="cp-body">{props.t("cp_extra_body")}</label>
                <textarea id="cp-body" dir="ltr" rows={2} class="sv-input sv-mono" placeholder='{"reasoning": {"effort": "none"}}' value={extraBodyText()} onInput={(e) => setExtraBodyText(e.currentTarget.value)} />
              </div>

              <div class="sv-row" style={{ "justify-content": "space-between", gap: "8px", "flex-wrap": "wrap" }}>
                <strong>{props.t("cp_models_label")} ({models().length})</strong>
                <div class="sv-row" style={{ gap: "6px" }}>
                  <input
                    dir="ltr"
                    class="sv-input sv-input--compact sv-mono"
                    aria-label={props.t("cp_add_model_ph")}
                    placeholder={props.t("cp_add_model_ph")}
                    value={newModelId()}
                    onInput={(e) => setNewModelId(e.currentTarget.value)}
                    onKeyDown={(e) => {
                      if (e.key === "Enter") {
                        e.preventDefault()
                        const id = newModelId().trim()
                        if (!id) {
                          setError(props.t("cp_err_empty_model"))
                          return
                        }
                        if (models().some((m) => m.id === id)) {
                          setError(props.t("cp_err_dup_model"))
                          return
                        }
                        setError(null)
                        setModels((prev) => [...prev, { id, name: id, model_type: protocol() === "transcriptions" ? "transcription" : "chat" }])
                        setNewModelId("")
                      }
                    }}
                  />
                  <button
                    type="button"
                    class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => {
                      const id = newModelId().trim()
                      if (!id) {
                        setError(props.t("cp_err_empty_model"))
                        return
                      }
                      if (models().some((m) => m.id === id)) {
                        setError(props.t("cp_err_dup_model"))
                        return
                      }
                      setError(null)
                      setModels((prev) => [...prev, { id, name: id, model_type: protocol() === "transcriptions" ? "transcription" : "chat" }])
                      setNewModelId("")
                    }}
                  >
                    {props.t("cp_add_btn")}
                  </button>
                  <button
                    type="button"
                    disabled={fetching() || busy() || deleting()}
                    class={`${glassClass("blue", { button: true, ripple: true })} g-btn g-btn--sm`}
                    onClick={() => void fetchModels()}
                  >
                    {fetching() ? props.t("cp_fetching") : props.t("cp_fetch_models")}
                  </button>
                </div>
              </div>
              <div class="sv-pmodal__models" style={{ "max-height": "180px" }}>
                <For each={models()} fallback={<p class="sv-muted" style={{ padding: "12px", margin: "0" }}>{props.t("cp_models_empty")}</p>}>
                  {(m) => (
                    <div class="sv-list-row">
                      <span class="sv-mono" dir="ltr" style={{ "font-size": "12px" }}>{m.id}</span>
                      <button type="button" class="sv-link-btn" onClick={() => setModels((prev) => prev.filter((x) => x.id !== m.id))}>{props.t("cp_remove")}</button>
                    </div>
                  )}
                </For>
              </div>

              <Show when={error()}>
                {(err) => <div class="sv-pmodal__note is-error" role="alert">{err()}</div>}
              </Show>
            </div>

            <div class="sv-pmodal__footer" style={{ "justify-content": "space-between" }}>
                <Show when={props.editing}>
                  {(ed) => (
                    <Show
                      when={confirmDelete()}
                      fallback={
                        <button
                          type="button"
                          class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                          disabled={deleting() || busy()}
                          onClick={() => setConfirmDelete(true)}
                        >
                          {deleting() ? props.t("cp_deleting") : props.t("cp_delete")}
                        </button>
                      }
                    >
                      <div class="sv-row" style={{ gap: "6px" }}>
                        <button
                          type="button"
                          class={`${glassClass("coral", { button: true, ripple: true })} g-btn g-btn--sm`}
                          disabled={deleting() || busy()}
                          onClick={() => void deleteProvider(ed())}
                        >
                          {deleting() ? props.t("cp_deleting") : props.t("cp_confirm_delete")}
                        </button>
                        <button
                          type="button"
                          class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`}
                          disabled={deleting()}
                          onClick={() => setConfirmDelete(false)}
                        >
                          {props.t("hub_cancel")}
                        </button>
                      </div>
                    </Show>
                  )}
                </Show>
                <div class="sv-row" style={{ gap: "8px", "margin-inline-start": "auto" }}>
                  <button type="button" class={`${glassClass("white", { button: true, ripple: true })} g-btn g-btn--sm`} onClick={props.onClose}>{props.t("hub_cancel")}</button>
                  <button type="button" disabled={busy() || deleting()} class={`${glassClass("mint", { button: true, ripple: true })} g-btn g-btn--sm`} onClick={() => void save()}>
                    {busy() ? props.t("cp_saving") : props.t("cp_save")}
                  </button>
                </div>
            </div>
          </div>
        </div>
      </Portal>
    </Show>
  )
}
