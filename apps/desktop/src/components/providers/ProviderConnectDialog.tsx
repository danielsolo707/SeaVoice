import { createEffect, createMemo, createSignal, For, onCleanup, Show, untrack } from "solid-js"
import { Portal } from "solid-js/web"
import { glassClass } from "@seavoice/sea-glass-kit"
import {
  daemon,
  openExternalUrl,
  type AccountSummary,
  type CatalogModelItem,
  type CatalogProviderItem,
  type OAuthPreset,
  type VerifyReport,
} from "../../lib/daemon.js"
import { lockBodyScroll } from "../../lib/scrollLock.js"
import { registerModalLayer } from "../../lib/focusTrap.js"
import { GlassSelect } from "../GlassSelect.js"
import { ProviderLogo } from "./ProviderLogo.js"
import { formatContext, formatCostPair, isModelExplicitlyFree, modalityLabel } from "./format.js"

type Step = "accounts" | "auth" | "oauth" | "models"

interface Props {
  open: boolean
  provider: CatalogProviderItem | null
  initialStep?: Step
  t: (k: string) => string
  onClose: () => void
  onChanged: () => void
  onUseModel?: (role: "translation" | "asr" | "fallback", model: CatalogModelItem, variant?: string) => void
  onToast: (msg: string) => void
}

function LockIcon() {
  return (
    <svg class="sv-pmodal__lock" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <rect x="3.5" y="7" width="9" height="6.5" rx="1.6" />
      <path d="M5.5 7V5a2.5 2.5 0 0 1 5 0v2" />
    </svg>
  )
}

function KeyIcon() {
  return (
    <svg viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <circle cx="7" cy="7" r="3.5" />
      <path d="m9.8 9.8 7 7M14 14l2-2M12 12l2-2" />
    </svg>
  )
}

function ExternalIcon() {
  return (
    <svg width="13" height="13" viewBox="0 0 20 20" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true">
      <path d="M11 4h5v5M16 4l-7.5 7.5" />
      <path d="M15 12v3a1 1 0 0 1-1 1H5a1 1 0 0 1-1-1V6a1 1 0 0 1 1-1h3" />
    </svg>
  )
}

/**
 * Multi-step provider connect dialog:
 *   accounts: manage/switch/rename/remove/add multiple DPAPI-encrypted accounts
 *   auth:     API key + setup variables + Advanced headers/URL + inline Test Connection
 *   oauth:    preset-driven OAuth sign-in (PKCE / device / key-exchange), zero manual URL fields
 *   models:   gated, searchable post-connect model picker with Use MT / ASR / Fallback
 */
export function ProviderConnectDialog(props: Props) {
  const [step, setStep] = createSignal<Step>("auth")
  const [accounts, setAccounts] = createSignal<AccountSummary[]>([])
  const [envDetected, setEnvDetected] = createSignal<string[]>([])
  const [editingId, setEditingId] = createSignal<string | null>(null)
  const [addingAccount, setAddingAccount] = createSignal(false)
  const [confirmRemoveId, setConfirmRemoveId] = createSignal<string | null>(null)
  const [label, setLabel] = createSignal(props.t("pc_default_label"))
  const [apiKey, setApiKey] = createSignal("")
  const [baseUrl, setBaseUrl] = createSignal("")
  const [authHeaderMode, setAuthHeaderMode] = createSignal("")
  const [setupVars, setSetupVars] = createSignal<Record<string, string>>({})
  const [extraHeadersText, setExtraHeadersText] = createSignal("")
  const [showAdvanced, setShowAdvanced] = createSignal(false)
  const [busy, setBusy] = createSignal(false)
  const [testing, setTesting] = createSignal(false)
  const [testReport, setTestReport] = createSignal<VerifyReport | null>(null)
  const [formError, setFormError] = createSignal<string | null>(null)
  const [accountBusyId, setAccountBusyId] = createSignal<string | null>(null)

  // OAuth (preset-driven)
  const [oauthPresets, setOauthPresets] = createSignal<OAuthPreset[]>([])
  const [oauthAttempt, setOauthAttempt] = createSignal<{
    id: string
    url: string
    userCode?: string | null
    flow?: string
  } | null>(null)
  const [oauthPasteUrl, setOauthPasteUrl] = createSignal("")
  const [oauthOpenFailed, setOauthOpenFailed] = createSignal(false)
  const [oauthCopied, setOauthCopied] = createSignal(false)
  let oauthTimer: number | undefined
  let oauthSession = 0
  let oauthCopiedTimer: number | undefined

  // Connected models step
  const [models, setModels] = createSignal<CatalogModelItem[]>([])
  const [modelsTotal, setModelsTotal] = createSignal(0)
  const [modelQuery, setModelQuery] = createSignal("")
  const [modelTypeFilter, setModelTypeFilter] = createSignal<string>("all")
  const [modelsLoading, setModelsLoading] = createSignal(false)

  const clearTimer = () => {
    if (oauthTimer) {
      window.clearInterval(oauthTimer)
      oauthTimer = undefined
    }
  }
  /** Stop polling, invalidate in-flight async callbacks, and cancel any server-side attempt. */
  const abortOauth = () => {
    oauthSession++
    clearTimer()
    if (oauthCopiedTimer) {
      window.clearTimeout(oauthCopiedTimer)
      oauthCopiedTimer = undefined
    }
    const att = untrack(oauthAttempt)
    setOauthAttempt(null)
    setOauthPasteUrl("")
    setOauthOpenFailed(false)
    setOauthCopied(false)
    if (att) void daemon.oauthCancel(att.id)
  }
  onCleanup(() => {
    // Invalidate any in-flight OAuth start/status/paste callback on unmount too.
    oauthSession++
    clearTimer()
    if (oauthCopiedTimer) {
      window.clearTimeout(oauthCopiedTimer)
      oauthCopiedTimer = undefined
    }
    const att = untrack(oauthAttempt)
    setOauthAttempt(null)
    if (att) void daemon.oauthCancel(att.id)
  })

  const oauthErrorMessage = (raw: string): string => {
    const lower = raw.toLowerCase()
    // OpenRouter's browser sign-in endpoint reports a missing/expired auth
    // cookie with these messages; other providers use "session has expired"
    // generically, so only map the cookie hint to the OpenRouter-specific fix.
    if (props.provider?.id === "openrouter" && lower.includes("no user or org id found in auth cookie")) {
      return props.t("pc_oauth_err_openrouter_cookie")
    }
    if (lower.includes("session has expired")) {
      return props.t("pc_oauth_expired")
    }
    if (lower.includes("access_denied") || lower.includes("user denied")) {
      return props.t("pc_oauth_err_denied")
    }
    return raw
  }

  const keyPageUrl = (providerId: string): string | null => {
    const map: Record<string, string> = {
      openrouter: "https://openrouter.ai/settings/keys",
      openai: "https://platform.openai.com/api-keys",
      anthropic: "https://console.anthropic.com/settings/keys",
      google: "https://aistudio.google.com/app/apikey",
      groq: "https://console.groq.com/keys",
      deepseek: "https://platform.deepseek.com/api_keys",
    }
    return map[providerId] ?? null
  }

  const copyOauthLink = async () => {
    const att = oauthAttempt()
    if (!att) return
    try {
      await navigator.clipboard.writeText(att.url)
      setOauthCopied(true)
      if (oauthCopiedTimer) window.clearTimeout(oauthCopiedTimer)
      oauthCopiedTimer = window.setTimeout(() => setOauthCopied(false), 1800)
    } catch {
      // The URL is shown in a selectable field, so manual copy still works.
    }
  }

  const modelsUnlocked = createMemo(
    () => props.provider?.is_local === true || accounts().length > 0 || envDetected().length > 0,
  )
  // Before connecting, show only the sign-in methods (API key / OAuth).
  // Once connected, those collapse away and only Accounts + Models stay visible,
  // unless the user is explicitly adding or editing an account.
  const showConnectTabs = createMemo(
    () =>
      accounts().length === 0 ||
      addingAccount() ||
      editingId() !== null ||
      step() === "auth" ||
      step() === "oauth",
  )
  const activeAccountId = createMemo(() => accounts().find((a) => a.active)?.id ?? accounts()[0]?.id ?? null)
  const editingAccount = createMemo(() => accounts().find((a) => a.id === editingId()) ?? null)
  let modelsSeq = 0
  let presetsSeq = 0
  let detailSeq = 0
  let cardRef: HTMLDivElement | undefined

  const loadProviderModels = async (pid: string, accountId?: string | null) => {
    const seq = ++modelsSeq
    setModelsLoading(true)
    setModels([])
    setModelsTotal(0)
    try {
      let nextList: CatalogModelItem[] | null = null
      let nextTotal = 0
      if (accountId) {
        const disc = await daemon.providerDiscoverModels({ provider_id: pid, account_id: accountId })
        if (seq !== modelsSeq) return
        if (disc?.ok && disc.data?.ok && Array.isArray(disc.data.models)) {
          nextList = disc.data.models.filter((m) => m.status !== "deprecated")
          nextTotal = disc.data.count ?? nextList.length
        }
      }
      if (!nextList) {
        const r = await daemon.catalogProviderModels(pid, { limit: 1000 })
        if (seq !== modelsSeq) return
        if (r?.ok) {
          nextList = (r.models ?? []).filter((m) => m.status !== "deprecated")
          nextTotal = r.total ?? nextList.length
        } else {
          setFormError("Failed to load models from local daemon.")
        }
      }
      if (nextList) {
        setModels(nextList)
        setModelsTotal(nextTotal)
      }
    } catch {
      if (seq === modelsSeq) setFormError("Daemon unreachable while loading models.")
    } finally {
      if (seq === modelsSeq) setModelsLoading(false)
    }
  }

  // Automatically unlock + load models as soon as a verified connection exists.
  createEffect(() => {
    if (!props.open || !props.provider) return
    const pid = props.provider.id
    const unlocked = modelsUnlocked()
    const aid = activeAccountId()
    void pid
    void aid
    if (unlocked) {
      void loadProviderModels(pid, aid)
    } else {
      setModels([])
      setModelsTotal(0)
    }
  })

  const loadOauthPresets = async (p: CatalogProviderItem) => {
    const seq = ++presetsSeq
    setOauthPresets([])
    try {
      const r = await daemon.oauthPresets(p.id)
      if (seq !== presetsSeq) return
      const list = r?.ok ? (r.presets ?? []) : []
      setOauthPresets(list)
      if (list.length === 0 && step() === "oauth") setStep("auth")
    } catch {
      if (seq === presetsSeq) setOauthPresets([])
    }
  }

  const prepareNewAccount = (p: CatalogProviderItem) => {
    setEditingId(null)
    setLabel(
      accounts().length === 0
        ? props.t("pc_default_label")
        : `${props.t("pc_account_name_prefix")} ${accounts().length + 1}`,
    )
    setApiKey("")
    setBaseUrl("")
    setAuthHeaderMode("")
    const vars: Record<string, string> = {}
    for (const f of p.setup_fields ?? []) {
      vars[f.key] = f.default_value ?? ""
    }
    setSetupVars(vars)
    setExtraHeadersText("")
    setTestReport(null)
    setFormError(null)
  }

  const prepareEditAccount = (_p: CatalogProviderItem, acc: AccountSummary) => {
    setAddingAccount(false)
    setEditingId(acc.id)
    setLabel(acc.label)
    setApiKey("") // Blank input preserves existing saved key in VaultV2!
    setBaseUrl(acc.base_url ?? "")
    setAuthHeaderMode(acc.auth_header_mode ?? "")
    // Do NOT overwrite setup_vars with catalog defaults or clear stored extra_headers.
    // Only send fields that the user actually changed when saving an existing account.
    setSetupVars({})
    setExtraHeadersText("")
    setTestReport(null)
    setFormError(null)
    setStep("auth")
  }

  const loadDetail = async (p: CatalogProviderItem) => {
    const seq = ++detailSeq
    const det = await daemon.catalogProviderDetail(p.id)
    if (seq !== detailSeq) return
    if (det?.ok) {
      setAccounts(det.accounts ?? [])
      setEnvDetected(det.env_detected ?? det.provider.env_detected ?? [])
      if (props.initialStep) {
        setStep(props.initialStep)
      } else if ((det.accounts ?? []).length > 0) {
        setStep("accounts")
        setEditingId(null)
        setAddingAccount(false)
      } else {
        setStep("auth")
        prepareNewAccount(p)
      }
    } else {
      setAccounts([])
      setEnvDetected([])
      setStep("auth")
      prepareNewAccount(p)
      setFormError("Unable to load provider details from daemon.")
    }
  }

  createEffect(() => {
    if (!props.open || !props.provider) {
      detailSeq++
      presetsSeq++
      modelsSeq++
      setAccounts([])
      setEnvDetected([])
      setModels([])
      setModelsTotal(0)
      setApiKey("")
      setBaseUrl("")
      setLabel("")
      setAuthHeaderMode("")
      setSetupVars({})
      setExtraHeadersText("")
      setShowAdvanced(false)
      abortOauth()
      return
    }
    const p = props.provider
    // Synchronous scroll lock: released when open flips false or component unmounts.
    onCleanup(lockBodyScroll())
    // Reset all per-provider state immediately so a previous provider's account/secret/models never flash.
    setAccounts([])
    setEnvDetected([])
    setModels([])
    setModelsTotal(0)
    setStep(props.initialStep ?? "auth")
    setLabel("")
    setApiKey("")
    setBaseUrl("")
    setAuthHeaderMode("")
    setSetupVars({})
    setExtraHeadersText("")
    setShowAdvanced(false)
    setTestReport(null)
    setFormError(null)
    setConfirmRemoveId(null)
    setEditingId(null)
    setAddingAccount(false)
    setModelQuery("")
    setModelTypeFilter("all")
    abortOauth()
    void loadDetail(p)
    void loadOauthPresets(p)
  })

  const parseExtraHeaders = (): Record<string, string> => {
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

  const runTest = async () => {
    const p = props.provider
    if (!p) return
    setTesting(true)
    setFormError(null)
    setTestReport(null)
    try {
      const extra = parseExtraHeaders()
      const res = await daemon.providerTest({
        provider_id: p.id,
        account_id: editingId() ?? undefined,
        api_key: apiKey().trim() || undefined,
        base_url: baseUrl().trim() || undefined,
        auth_header_mode: authHeaderMode() || undefined,
        setup_vars: Object.keys(setupVars()).length > 0 ? setupVars() : undefined,
        extra_headers: Object.keys(extra).length > 0 ? extra : undefined,
      })
      if (res.data) {
        setTestReport(res.data)
      } else {
        setFormError(props.t("pc_err_daemon_offline"))
      }
    } finally {
      setTesting(false)
    }
  }

  const saveAccount = async () => {
    const p = props.provider
    if (!p) return
    // A key is only mandatory when the provider has no non-key auth route:
    // every auth mode is "api-key" (or the list is empty), it is not local, and
    // no env var was detected. `env` mode is covered by envDetected below.
    const hasNonKeyAuthMode = p.auth_modes.some((mode) => mode !== "api-key" && mode !== "env")
    const keyRequired = !p.is_local && !hasNonKeyAuthMode && envDetected().length === 0
    if (!editingId() && keyRequired && !apiKey().trim()) {
      setFormError(props.t("pc_api_key_required"))
      return
    }
    setBusy(true)
    setFormError(null)
    try {
      const extra = parseExtraHeaders()
      const vars = setupVars()
      const res = await daemon.vaultV2Upsert({
        id: editingId() ?? undefined,
        provider_id: p.id,
        label: label().trim() || props.t("pc_default_label"),
        // Preserve auth_kind for existing (e.g. OAuth) accounts.
        auth_kind: editingAccount()?.auth_kind ?? (p.id === "amazon-bedrock" ? "aws-sigv4" : "api-key"),
        api_key: apiKey().trim() || undefined, // Blank preserves existing key!
        base_url: baseUrl().trim() || undefined,
        auth_header_mode: authHeaderMode() || undefined,
        ...(Object.keys(vars).length > 0 ? { setup_vars: vars } : {}),
        ...(Object.keys(extra).length > 0 ? { extra_headers: extra } : {}),
        // Only auto-activate brand-new accounts. Editing omits `activate` so the
        // backend preserves the account's existing active/inactive state.
        ...(editingId() ? {} : { activate: true }),
      })
      if (!res.ok || !res.data?.ok) {
        setFormError(
          res.data?.error ??
            (res.status === 0 ? props.t("pc_err_daemon_offline") : props.t("pc_err_save_failed")),
        )
        return
      }
      props.onChanged()
      await loadDetail(p)
      setApiKey("")
      props.onToast(`${p.name} ${props.t("pc_saved")}`)
      setStep("models")
    } finally {
      setBusy(false)
    }
  }

  const activateAccount = async (p: CatalogProviderItem, acc: AccountSummary) => {
    if (accountBusyId()) return
    setAccountBusyId(acc.id)
    setFormError(null)
    try {
      const res = await daemon.vaultV2Activate(acc.id)
      if (!res.ok || !res.data?.ok) {
        setFormError(
          res.data?.error ??
            (res.status === 0 ? props.t("pc_err_daemon_offline") : props.t("pc_err_activate_failed")),
        )
        return
      }
      props.onChanged()
      await loadDetail(p)
    } finally {
      setAccountBusyId(null)
    }
  }

  const removeAccount = async (p: CatalogProviderItem, acc: AccountSummary) => {
    if (accountBusyId()) return
    setAccountBusyId(acc.id)
    setFormError(null)
    try {
      const res = await daemon.vaultV2Delete(acc.id)
      if (!res.ok || !res.data?.ok) {
        setFormError(
          res.data?.error ??
            (res.status === 0 ? props.t("pc_err_daemon_offline") : props.t("pc_err_remove_failed")),
        )
        return
      }
      setConfirmRemoveId(null)
      props.onChanged()
      await loadDetail(p)
    } finally {
      setAccountBusyId(null)
    }
  }

  const startOauth = async (preset: OAuthPreset) => {
    const p = props.provider
    if (!p || busy() || oauthAttempt()) return
    setBusy(true)
    setFormError(null)
    setOauthOpenFailed(false)
    setOauthCopied(false)
    clearTimer()
    const session = ++oauthSession
    try {
      const r = await daemon.oauthStart({
        provider_id: p.id,
        method_id: preset.method_id,
        label: label().trim() || preset.label,
      })
      if (session !== oauthSession || !props.open) {
        // Dialog closed / provider switched while the request was in flight.
        if (r.ok && r.data?.status) void daemon.oauthCancel(r.data.status.attempt_id)
        return
      }
      if (!r.ok || !r.data?.status) {
        setFormError(
          oauthErrorMessage(
            r.data?.error ??
              (r.status === 0 ? props.t("pc_err_daemon_offline") : props.t("pc_err_oauth_start_failed")),
          ),
        )
        return
      }
      const st = r.data.status
      setOauthAttempt({ id: st.attempt_id, url: st.authorize_url, userCode: st.user_code, flow: preset.flow })
      setOauthPasteUrl("")
      const opened = await openExternalUrl(st.authorize_url)
      if (session !== oauthSession || !props.open) {
        void daemon.oauthCancel(st.attempt_id)
        return
      }
      if (!opened) {
        setOauthOpenFailed(true)
        setFormError(props.t("pc_oauth_open_failed"))
      }
      let networkFailures = 0
      let pollInFlight = false
      oauthTimer = window.setInterval(async () => {
        if (pollInFlight) return
        if (session !== oauthSession || !props.open || oauthAttempt()?.id !== st.attempt_id) return
        pollInFlight = true
        try {
          const poll = await daemon.oauthStatus(st.attempt_id)
          if (session !== oauthSession || !props.open || oauthAttempt()?.id !== st.attempt_id) return
          if (poll.status === 404) {
            clearTimer()
            setOauthAttempt(null)
            setFormError(props.t("pc_oauth_expired"))
            return
          }
          if (!poll.ok) {
            if (poll.status === 0) {
              // Transient network blip (e.g. daemon warm-up) — retry a few times.
              networkFailures++
              if (networkFailures >= 8) {
                clearTimer()
                setOauthAttempt(null)
                setFormError(props.t("pc_oauth_daemon_lost"))
              }
            } else {
              clearTimer()
              setOauthAttempt(null)
              setFormError(oauthErrorMessage(poll.data?.error ?? props.t("pc_oauth_expired")))
            }
            return
          }
          networkFailures = 0
          const state = poll.data?.status?.state
          if (state === "complete") {
            clearTimer()
            setOauthAttempt(null)
            setFormError(null)
            props.onChanged()
            await loadDetail(p)
            if (session !== oauthSession || !props.open) return
            props.onToast(`${p.name} ${props.t("pc_oauth_connected")}`)
            setStep("models")
          } else if (state === "failed" || state === "cancelled") {
            clearTimer()
            setFormError(
              state === "cancelled"
                ? props.t("pc_oauth_cancelled")
                : oauthErrorMessage(poll.data?.status?.error ?? props.t("pc_err_oauth_failed")),
            )
            setOauthAttempt(null)
          }
        } finally {
          pollInFlight = false
        }
      }, 1200)
    } finally {
      setBusy(false)
    }
  }

  const submitOauthPaste = async () => {
    const att = oauthAttempt()
    const p = props.provider
    if (!att || !p || !oauthPasteUrl().trim() || busy()) return
    const session = oauthSession
    setBusy(true)
    setFormError(null)
    try {
      const r = await daemon.oauthPaste(att.id, oauthPasteUrl().trim())
      if (session !== oauthSession || oauthAttempt()?.id !== att.id || !props.open) return
      if (r.ok && r.data?.status?.state === "complete") {
        clearTimer()
        setOauthAttempt(null)
        setOauthPasteUrl("")
        setFormError(null)
        props.onChanged()
        await loadDetail(p)
        if (session !== oauthSession || !props.open) return
        props.onToast(`${p.name} ${props.t("pc_oauth_connected")}`)
        setStep("models")
      } else {
        // Any paste failure is terminal server-side (the attempt is marked failed),
        // so stop polling and let the user start a fresh attempt.
        clearTimer()
        setOauthAttempt(null)
        setFormError(
          oauthErrorMessage(
            r.data?.status?.error ??
              r.data?.error ??
              (r.status === 0 ? props.t("pc_err_daemon_offline") : props.t("pc_oauth_err_invalid_redirect")),
          ),
        )
      }
    } finally {
      setBusy(false)
    }
  }

  const filteredModels = createMemo(() => {
    const q = modelQuery().trim().toLowerCase()
    const tf = modelTypeFilter()
    return models().filter((m) => {
      if (tf !== "all" && m.model_type !== tf) return false
      if (!q) return true
      return m.name.toLowerCase().includes(q) || m.id.toLowerCase().includes(q)
    })
  })

  const exitAccountForm = () => {
    setEditingId(null)
    setAddingAccount(false)
    setFormError(null)
  }

  const handleClose = () => {
    abortOauth()
    props.onClose()
  }

  createEffect(() => {
    if (!props.open) return
    onCleanup(registerModalLayer(() => cardRef, () => handleClose()))
  })

  return (
    <Show when={props.open && props.provider}>
      {(prov) => (
        <Portal>
          <div
            class="sv-modal-backdrop"
            onClick={(e) => {
              if (e.target === e.currentTarget && !oauthAttempt()) handleClose()
            }}
          >
            <div
              ref={cardRef}
              class={`${glassClass("white", { still: true })} sv-pmodal ${step() === "models" ? "sv-pmodal--wide" : ""}`}
              role="dialog"
              aria-modal="true"
              aria-label={`${props.t("pc_aria_connect")} ${prov().name}`}
            >
              {/* Header */}
              <div class="sv-pmodal__head">
                <div class="sv-pmodal__identity">
                  <ProviderLogo id={prov().id} name={prov().name} size={26} />
                  <div class="sv-pmodal__identity-text">
                    <h3 class="sv-pmodal__title">{prov().name}</h3>
                    <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                      {prov().id}
                      {prov().primary_protocol ? ` · ${prov().primary_protocol}` : ""}
                      {` · ${prov().model_count} ${props.t("hub_models_count")}`}
                    </span>
                  </div>
                </div>
                <div class="sv-pmodal__head-actions">
                  <Show when={prov().doc}>
                    {(docUrl) => (
                      <button
                        type="button"
                        class="sv-btn sv-btn--ghost sv-btn--sm"
                        onClick={() => void openExternalUrl(docUrl())}
                      >
                        {props.t("pc_docs")}
                        <ExternalIcon />
                      </button>
                    )}
                  </Show>
                  <button
                    type="button"
                    class="sv-banner-close"
                    aria-label={props.t("pc_close")}
                    onClick={handleClose}
                  >
                    <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round">
                      <path d="M18 6 6 18M6 6l12 12" />
                    </svg>
                  </button>
                </div>
              </div>

              {/* Segmented tabs */}
              <div class="sv-pmodal__tabs" role="tablist">
                <Show when={accounts().length > 0}>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={step() === "accounts"}
                    class={`sv-pmodal__tab ${step() === "accounts" ? "is-active" : ""}`}
                    onClick={() => {
                      exitAccountForm()
                      setStep("accounts")
                    }}
                  >
                    {props.t("pc_tab_accounts")} ({accounts().length})
                  </button>
                </Show>
                <Show when={showConnectTabs()}>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={step() === "auth"}
                    class={`sv-pmodal__tab ${step() === "auth" ? "is-active" : ""}`}
                    onClick={() => setStep("auth")}
                  >
                    {editingId() ? props.t("pc_tab_edit_credentials") : props.t("pc_tab_api_key")}
                  </button>
                </Show>
                <Show when={showConnectTabs() && oauthPresets().length > 0}>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={step() === "oauth"}
                    class={`sv-pmodal__tab ${step() === "oauth" ? "is-active" : ""}`}
                    onClick={() => setStep("oauth")}
                  >
                    {props.t("pc_tab_oauth")}
                  </button>
                </Show>
                <Show when={modelsUnlocked()}>
                  <button
                    type="button"
                    role="tab"
                    aria-selected={step() === "models"}
                    class={`sv-pmodal__tab ${step() === "models" ? "is-active" : ""}`}
                    onClick={() => {
                      exitAccountForm()
                      setStep("models")
                    }}
                  >
                    {props.t("pc_tab_models")}
                    <Show when={modelsUnlocked()}>({modelsTotal()})</Show>
                  </button>
                </Show>
              </div>

              {/* Body */}
              <div class="sv-pmodal__body">
                <Show when={envDetected().length > 0}>
                  <div class="sv-pmodal__note is-ok">
                    {props.t("pc_env_detected")} <code dir="ltr">{envDetected().join(", ")}</code>
                  </div>
                </Show>

                {/* STEP 1: ACCOUNTS */}
                <Show when={step() === "accounts"}>
                  <Show when={formError()}>
                    {(err) => <div class="sv-pmodal__note is-error" role="alert">{err()}</div>}
                  </Show>
                  <div class="sv-group-card">
                    <For each={accounts()}>
                      {(acc) => (
                        <div class="sv-list-row sv-pmodal__account-row">
                          <div class="sv-list-row__main">
                            <div class="sv-row" style={{ gap: "7px" }}>
                              <strong>{acc.label}</strong>
                              <Show when={acc.active}>
                                <span class="sv-mini-tag is-green">{props.t("pc_tag_active")}</span>
                              </Show>
                              <Show when={acc.oauth_rejected || acc.status === "invalidated"}>
                                <span class="sv-mini-tag is-coral">{props.t("pc_tag_reauth")}</span>
                              </Show>
                              <Show when={acc.cooldown_until}>
                                <span class="sv-mini-tag is-amber">{props.t("pc_tag_cooldown")}</span>
                              </Show>
                              <Show when={acc.last_latency_ms && acc.status === "ok"}>
                                <span class="sv-mini-tag">{acc.last_latency_ms}ms</span>
                              </Show>
                            </div>
                            <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>
                              {acc.key_hint || acc.auth_kind}
                              {acc.base_url ? ` · ${acc.base_url}` : ""}
                              {acc.last_error ? ` · ${acc.last_error}` : ""}
                            </span>
                          </div>
                          <div class="sv-list-row__action">
                            <Show when={!acc.active}>
                              <button
                                type="button"
                                class="sv-btn sv-btn--ghost sv-btn--sm"
                                disabled={accountBusyId() !== null}
                                onClick={() => void activateAccount(prov(), acc)}
                              >
                                {props.t("pc_account_activate")}
                              </button>
                            </Show>
                            <button
                              type="button"
                              class="sv-btn sv-btn--ghost sv-btn--sm"
                              disabled={accountBusyId() !== null}
                              onClick={() => prepareEditAccount(prov(), acc)}
                            >
                              {props.t("pc_account_edit")}
                            </button>
                            <Show
                              when={confirmRemoveId() === acc.id}
                              fallback={
                                <button
                                  type="button"
                                  class="sv-btn sv-btn--ghost sv-btn--sm sv-btn--danger-text"
                                  disabled={accountBusyId() !== null}
                                  onClick={() => setConfirmRemoveId(acc.id)}
                                >
                                  {props.t("pc_remove")}
                                </button>
                              }
                            >
                              <button
                                type="button"
                                class="sv-btn sv-btn--danger sv-btn--sm"
                                disabled={accountBusyId() !== null}
                                onClick={() => void removeAccount(prov(), acc)}
                              >
                                {props.t("pc_remove_confirm")}
                              </button>
                              <button
                                type="button"
                                class="sv-btn sv-btn--ghost sv-btn--sm"
                                disabled={accountBusyId() !== null}
                                onClick={() => setConfirmRemoveId(null)}
                              >
                                {props.t("hub_cancel")}
                              </button>
                            </Show>
                          </div>
                        </div>
                      )}
                    </For>
                  </div>
                  <div class="sv-row" style={{ "justify-content": "space-between" }}>
                    <span class="sv-muted" style={{ "font-size": "12px" }}>
                      {props.t("pc_accounts_rotate_hint")}
                    </span>
                    <button
                      type="button"
                      class="sv-btn sv-btn--primary sv-btn--sm"
                      onClick={() => {
                        prepareNewAccount(prov())
                        setAddingAccount(true)
                        setStep("auth")
                      }}
                    >
                      {props.t("pc_account_add")}
                    </button>
                  </div>
                </Show>

                {/* STEP 2: API KEY & FORM */}
                <Show when={step() === "auth"}>
                  <div class="sv-field">
                    <label for="pc-label">{props.t("pc_label_account")}</label>
                    <input
                      id="pc-label"
                      class="sv-input"
                      placeholder={props.t("pc_label_placeholder")}
                      value={label()}
                      onInput={(e) => setLabel(e.currentTarget.value)}
                    />
                  </div>

                  <div class="sv-field">
                    <label for="pc-key">
                      {props.t("pc_tab_api_key")}
                      <Show when={editingAccount()?.key_hint}>
                        {(hint) => (
                          <span class="sv-muted">
                            {" "}({props.t("pc_key_saved")}: <span class="sv-mono" dir="ltr">{hint()}</span> — {props.t("pc_key_leave_blank")})
                          </span>
                        )}
                      </Show>
                    </label>
                    <input
                      id="pc-key"
                      dir="ltr"
                      type="password"
                      autocomplete="off"
                      class="sv-input sv-mono"
                      placeholder={editingId() ? props.t("pc_key_ph_edit") : (prov().env[0] ? `${prov().env[0]}...` : props.t("pc_key_ph_new"))}
                      value={apiKey()}
                      onInput={(e) => setApiKey(e.currentTarget.value)}
                    />
                  </div>

                  <Show when={prov().setup_fields.length > 0}>
                    <div class="sv-pmodal__grid">
                      <For each={prov().setup_fields}>
                        {(f) => (
                          <div class="sv-field">
                            <label for={`sf-${f.key}`}>{f.label}{f.required ? " *" : ""}</label>
                            <Show
                              when={f.options.length > 0}
                              fallback={
                                <input
                                  id={`sf-${f.key}`}
                                  dir="ltr"
                                  type={/(secret|token|password|credential|api[_-]?key)/i.test(f.key) ? "password" : "text"}
                                  class="sv-input sv-mono"
                                  placeholder={f.placeholder}
                                  value={setupVars()[f.key] ?? ""}
                                  onInput={(e) => setSetupVars((prev) => ({ ...prev, [f.key]: e.currentTarget.value }))}
                                />
                              }
                            >
                              <GlassSelect
                                id={`sf-${f.key}`}
                                ariaLabel={f.label}
                                size="md"
                                value={setupVars()[f.key] ?? f.default_value ?? ""}
                                options={f.options.map((o) => ({ value: o, label: o }))}
                                onChange={(val) => setSetupVars((prev) => ({ ...prev, [f.key]: val }))}
                              />
                            </Show>
                            <span class="sv-muted" style={{ "font-size": "11px" }}>{f.description}</span>
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>

                  <button
                    type="button"
                    class="sv-link-btn"
                    style={{ "align-self": "flex-start" }}
                    onClick={() => setShowAdvanced((v) => !v)}
                  >
                    {showAdvanced()
                      ? `▾ ${props.t("pc_adv_hide")}`
                      : `▸ ${props.t("pc_adv_show")}`}
                  </button>

                  <Show when={showAdvanced()}>
                    <div class="sv-pmodal__adv">
                      <div class="sv-field">
                        <label for="pc-url">{props.t("pc_label_base_url")}</label>
                        <input
                          id="pc-url"
                          dir="ltr"
                          class="sv-input sv-mono"
                          placeholder={prov().default_base_url ?? props.t("pc_base_url_ph")}
                          value={baseUrl()}
                          onInput={(e) => setBaseUrl(e.currentTarget.value)}
                        />
                      </div>
                      <div class="sv-field">
                        <label for="pc-auth-mode">{props.t("pc_label_auth_mode")}</label>
                        <GlassSelect
                          id="pc-auth-mode"
                          ariaLabel={props.t("pc_label_auth_mode")}
                          size="md"
                          value={authHeaderMode() || "auto"}
                          options={[
                            { value: "auto", label: props.t("pc_auth_mode_auto") },
                            { value: "bearer", label: props.t("pc_auth_mode_bearer") },
                            { value: "x-api-key", label: props.t("pc_auth_mode_x_api_key") },
                            { value: "api-key", label: props.t("pc_auth_mode_api_key_azure") },
                            { value: "x-goog-api-key", label: props.t("pc_auth_mode_x_goog") },
                            { value: "token", label: props.t("pc_auth_mode_token_deepgram") },
                            { value: "xi-api-key", label: props.t("pc_auth_mode_xi_elevenlabs") },
                            { value: "none", label: props.t("pc_auth_mode_none") },
                          ]}
                          onChange={(val) => setAuthHeaderMode(val === "auto" ? "" : val)}
                        />
                      </div>
                      <div class="sv-field">
                        <label for="pc-hdrs">{props.t("pc_label_extra_headers")}</label>
                        <textarea
                          id="pc-hdrs"
                          dir="ltr"
                          rows={2}
                          class="sv-input sv-mono"
                          placeholder={props.t("pc_extra_headers_ph")}
                          value={extraHeadersText()}
                          onInput={(e) => setExtraHeadersText(e.currentTarget.value)}
                        />
                      </div>
                    </div>
                  </Show>

                  <Show when={formError()}>
                    {(err) => <div class="sv-pmodal__note is-error" role="alert">{err()}</div>}
                  </Show>

                  <Show when={testReport()}>
                    {(rep) => (
                      <div class={`sv-pmodal__note ${rep().ok ? "is-ok" : "is-error"}`}>
                        <Show
                          when={rep().ok}
                          fallback={
                            <>
                              <strong>
                                {props.t("pc_test_failed")} ({rep().error?.kind ?? props.t("pc_error_generic")})
                                {" · "}{rep().latency_ms}ms
                              </strong>
                              <div>{rep().error?.message}</div>
                              <div class="sv-muted">{rep().error?.fix_hint}</div>
                            </>
                          }
                        >
                          <strong>
                            {props.t("pc_test_ok")}
                            {" · "}{rep().latency_ms}ms ({rep().protocol})
                          </strong>
                          <Show when={rep().sample_output}>
                            <div class="sv-muted sv-mono" dir="ltr">{rep().sample_output}</div>
                          </Show>
                        </Show>
                      </div>
                    )}
                  </Show>

                </Show>

                {/* STEP 3: PRESET-DRIVEN OAUTH */}
                <Show when={step() === "oauth"}>
                  <Show
                    when={oauthPresets().length > 0}
                    fallback={
                      <div class="sv-pmodal__note is-warn">{props.t("pc_oauth_no_preset")}</div>
                    }
                  >
                    <div class="sv-pmodal__oauth-list">
                      <For each={oauthPresets()}>
                        {(preset) => (
                          <div class="sv-oauth-card">
                            <div class="sv-oauth-card__icon" aria-hidden="true"><KeyIcon /></div>
                            <div class="sv-oauth-card__main">
                              <div class="sv-oauth-card__title">{preset.label}</div>
                              <Show when={preset.description}>
                                <div class="sv-oauth-card__desc">{preset.description}</div>
                              </Show>
                            </div>
                            <button
                              type="button"
                              disabled={busy() || oauthAttempt() !== null}
                              class="sv-btn sv-btn--primary sv-btn--sm"
                              onClick={() => void startOauth(preset)}
                            >
                              {props.t("pc_oauth_signin")} {preset.label}
                            </button>
                          </div>
                        )}
                      </For>
                    </div>
                  </Show>

                  <Show when={prov().id === "openrouter"}>
                    <div class="sv-pmodal__note">
                      <span>{props.t("pc_oauth_openrouter_tip")}</span>
                      <div class="sv-row" style={{ gap: "8px", "flex-wrap": "wrap", "margin-top": "6px" }}>
                        <button
                          type="button"
                          class="sv-link-btn"
                          onClick={() => void openExternalUrl("https://openrouter.ai/settings/keys")}
                        >
                          {props.t("pc_oauth_open_keys")}
                          <ExternalIcon />
                        </button>
                      </div>
                    </div>
                  </Show>

                  <Show when={oauthAttempt()}>
                    {(att) => (
                      <div class="sv-pmodal__note is-ok">
                        <div class="sv-oauth-status">
                          <span class="sv-oauth-status__text">{props.t("pc_oauth_waiting")}</span>
                          <button
                            type="button"
                            class="sv-link-btn"
                            onClick={async () => {
                              const ok = await openExternalUrl(att().url)
                              if (ok) {
                                if (oauthOpenFailed()) {
                                  setOauthOpenFailed(false)
                                  setFormError((prev) => (prev === props.t("pc_oauth_open_failed") ? null : prev))
                                }
                              } else {
                                setOauthOpenFailed(true)
                                setFormError(props.t("pc_oauth_open_failed"))
                              }
                            }}
                          >
                            {att().flow === "device" ? props.t("pc_oauth_open_page") : props.t("pc_oauth_reopen")}
                            <ExternalIcon />
                          </button>
                        </div>
                        <Show when={att().userCode}>
                          {(code) => (
                            <div class="sv-oauth-code">
                              <span class="sv-muted">{props.t("pc_device_code")}</span>
                              <code dir="ltr">{code()}</code>
                            </div>
                          )}
                        </Show>
                        <Show when={att().flow === "device" || oauthOpenFailed()}>
                          <div class="sv-row" style={{ gap: "6px", "align-items": "center", "margin-top": "2px" }}>
                            <code
                              class="sv-mono"
                              dir="ltr"
                              style={{ flex: "1", "font-size": "11px", "word-break": "break-all", "user-select": "all" }}
                            >
                              {att().url}
                            </code>
                            <button
                              type="button"
                              class="sv-btn sv-btn--ghost sv-btn--sm"
                              onClick={() => void copyOauthLink()}
                            >
                              {oauthCopied() ? props.t("pc_oauth_copied") : props.t("pc_oauth_copy_link")}
                            </button>
                          </div>
                        </Show>
                        <details class="sv-oauth-fallback">
                          <summary>{props.t("pc_oauth_paste_toggle")}</summary>
                          <div class="sv-row" style={{ gap: "6px", "margin-top": "8px" }}>
                            <input
                              dir="ltr"
                              class="sv-input sv-mono"
                              style={{ flex: "1" }}
                              aria-label={props.t("pc_oauth_paste_ph")}
                              placeholder={props.t("pc_oauth_paste_ph")}
                              value={oauthPasteUrl()}
                              onInput={(e) => setOauthPasteUrl(e.currentTarget.value)}
                              onKeyDown={(e) => {
                                if (e.key === "Enter" && !busy()) {
                                  e.preventDefault()
                                  void submitOauthPaste()
                                }
                              }}
                            />
                            <button
                              type="button"
                              class="sv-btn sv-btn--primary sv-btn--sm"
                              disabled={busy()}
                              onClick={() => void submitOauthPaste()}
                            >
                              {props.t("pc_oauth_submit")}
                            </button>
                          </div>
                        </details>
                      </div>
                    )}
                  </Show>

                  <Show when={formError()}>
                    {(err) => (
                      <div class="sv-pmodal__note is-error" role="alert">
                        <span>{err()}</span>
                        <div class="sv-row" style={{ gap: "8px", "flex-wrap": "wrap", "margin-top": "6px" }}>
                          <Show when={!oauthAttempt() && oauthPresets().length > 0}>
                            <button
                              type="button"
                              class="sv-btn sv-btn--primary sv-btn--sm"
                              disabled={busy()}
                              onClick={() => void startOauth(oauthPresets()[0])}
                            >
                              {props.t("pc_oauth_try_again")}
                            </button>
                          </Show>
                          <Show when={!oauthAttempt()}>
                            <button
                              type="button"
                              class="sv-btn sv-btn--ghost sv-btn--sm"
                              onClick={() => {
                                setFormError(null)
                                setStep("auth")
                              }}
                            >
                              {props.t("pc_oauth_use_api_key")}
                            </button>
                          </Show>
                          <Show when={keyPageUrl(prov().id)}>
                            {(url) => (
                              <button
                                type="button"
                                class="sv-link-btn"
                                onClick={() => void openExternalUrl(url())}
                              >
                                {props.t("pc_oauth_open_keys")}
                                <ExternalIcon />
                              </button>
                            )}
                          </Show>
                        </div>
                      </div>
                    )}
                  </Show>
                </Show>

                {/* STEP 4: CONNECTED MODELS PICKER */}
                <Show when={step() === "models"}>
                  <Show
                    when={modelsUnlocked()}
                    fallback={
                      <div class="sv-pmodal__locked">
                        <LockIcon />
                        <div>
                          <strong>{props.t("pc_connect_first")}</strong>
                        </div>
                        <button type="button" class="sv-btn sv-btn--primary sv-btn--sm" onClick={() => setStep("auth")}>
                          {props.t("pc_tab_api_key")}
                        </button>
                      </div>
                    }
                  >
                    <div class="sv-row" style={{ gap: "8px", "flex-wrap": "wrap" }}>
                      <input
                        type="search"
                        class="sv-input sv-input--compact"
                        style={{ flex: "1", "min-width": "180px" }}
                        aria-label={props.t("pc_models_search")}
                        placeholder={props.t("pc_models_search")}
                        value={modelQuery()}
                        onInput={(e) => setModelQuery(e.currentTarget.value)}
                      />
                      <GlassSelect
                        id="pc-mtype"
                        ariaLabel={props.t("pc_models_type_aria")}
                        size="sm"
                        value={modelTypeFilter()}
                        options={[
                          { value: "all", label: props.t("pc_mtype_all") },
                          { value: "chat", label: props.t("pc_mtype_chat") },
                          { value: "transcription", label: props.t("pc_mtype_asr") },
                          { value: "speech", label: props.t("pc_mtype_tts") },
                          { value: "realtime", label: props.t("pc_mtype_realtime") },
                        ]}
                        onChange={(v) => setModelTypeFilter(v)}
                      />
                      <span class="sv-muted" style={{ "font-size": "11.5px", "white-space": "nowrap" }}>
                        {filteredModels().length} / {modelsTotal()}
                      </span>
                    </div>
                    <div class="sv-pmodal__models">
                      <Show when={!modelsLoading()} fallback={<p class="sv-muted" style={{ padding: "12px" }}>{props.t("pc_models_loading")}</p>}>
                        <For each={filteredModels()} fallback={<p class="sv-muted" style={{ padding: "12px" }}>{props.t("pc_models_empty")}</p>}>
                          {(m) => (
                            <div class="sv-list-row sv-pmodal__model-row">
                              <div class="sv-list-row__main">
                                <div class="sv-row" style={{ gap: "6px", "flex-wrap": "wrap" }}>
                                  <strong>{m.name}</strong>
                                  <span class="sv-mini-tag">{modalityLabel(m.model_type)}</span>
                                  <Show when={m.limit.context > 0}>
                                    <span class="sv-mini-tag">{formatContext(m.limit.context)}</span>
                                  </Show>
                                  <span class={`sv-mini-tag ${isModelExplicitlyFree(m) ? "is-green" : ""}`}>
                                    {formatCostPair(m)}
                                  </span>
                                  <Show when={m.reasoning.supported}>
                                    <span class="sv-mini-tag">{props.t("pc_tag_reasoning")}</span>
                                  </Show>
                                  <Show when={m.cost.promotion}>
                                    {(promo) => (
                                      <span class="sv-mini-tag is-green">
                                        {props.t("pc_tag_promo")} -{Math.round((1 - promo().factor) * 100)}%
                                      </span>
                                    )}
                                  </Show>
                                </div>
                                <span class="sv-muted sv-mono" dir="ltr" style={{ "font-size": "11px" }}>{m.id}</span>
                              </div>
                              <div class="sv-list-row__action">
                                <Show when={m.model_type === "transcription"}>
                                  <button
                                    type="button"
                                    class="sv-btn sv-btn--primary sv-btn--sm"
                                    onClick={() => props.onUseModel?.("asr", m)}
                                  >
                                    {props.t("pc_use_asr")}
                                  </button>
                                </Show>
                                <Show when={m.model_type === "chat"}>
                                  <button
                                    type="button"
                                    class="sv-btn sv-btn--primary sv-btn--sm"
                                    onClick={() => props.onUseModel?.("translation", m)}
                                  >
                                    {props.t("pc_use_mt")}
                                  </button>
                                  <button
                                    type="button"
                                    class="sv-btn sv-btn--ghost sv-btn--sm"
                                    onClick={() => props.onUseModel?.("fallback", m)}
                                  >
                                    {props.t("pc_add_fallback")}
                                  </button>
                                </Show>
                                <Show when={m.model_type === "speech" || m.model_type === "realtime"}>
                                  <span class="sv-muted" style={{ "font-size": "11px" }}>
                                    Catalog only
                                  </span>
                                </Show>
                              </div>
                            </div>
                          )}
                        </For>
                      </Show>
                    </div>
                  </Show>
                </Show>
              </div>
              <Show when={step() === "auth"}>
                <div class="sv-pmodal__footer">
                  <span class="sv-muted" style={{ "font-size": "11.5px" }}>
                    {modelsUnlocked() ? props.t("pc_models_unlocked_hint") : props.t("pc_connect_first")}
                  </span>
                  <div class="sv-row" style={{ gap: "8px" }}>
                    <button
                      type="button"
                      disabled={testing()}
                      class="sv-btn sv-btn--ghost"
                      onClick={() => void runTest()}
                    >
                      {testing() ? props.t("pc_testing") : props.t("pc_test_connection")}
                    </button>
                    <button
                      type="button"
                      disabled={busy()}
                      class="sv-btn sv-btn--primary"
                      onClick={() => void saveAccount()}
                    >
                      {busy() ? props.t("pc_saving") : editingId() ? props.t("pc_save_changes") : props.t("pc_save_pick")}
                    </button>
                  </div>
                </div>
              </Show>
              <Show when={step() === "oauth" && oauthAttempt()}>
                <div class="sv-pmodal__footer">
                  <span />
                  <button
                    type="button"
                    class="sv-btn sv-btn--ghost"
                    onClick={() => abortOauth()}
                  >
                    {props.t("pc_oauth_cancel")}
                  </button>
                </div>
              </Show>
            </div>
          </div>
        </Portal>
      )}
    </Show>
  )
}
