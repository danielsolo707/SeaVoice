/**
 * Typed live client for SeaVoice Engine Daemon (http://127.0.0.1:8787) + Tauri v2 IPC.
 * Gracefully degrades when running standalone UI preview without daemon running.
 */

export const DAEMON_BASE = "http://127.0.0.1:8787"

// Per-install daemon token (mutating endpoints require it). Fetched once
// over Tauri IPC; in a plain browser preview there is no token and the
// daemon will refuse mutations, which is the intended safe default.
let daemonToken: string | null = null
let daemonTokenPromise: Promise<string | null> | null = null

async function fetchDaemonToken(): Promise<string | null> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string) => Promise<unknown> }
  }
  if (!win.__TAURI_INTERNALS__?.invoke) return null
  try {
    const tok = await win.__TAURI_INTERNALS__.invoke("get_daemon_token")
    return typeof tok === "string" && tok.length >= 32 ? tok : null
  } catch {
    return null
  }
}

async function authHeaders(): Promise<Record<string, string>> {
  if (!daemonToken) {
    daemonTokenPromise ??= fetchDaemonToken()
    daemonToken = await daemonTokenPromise
    if (!daemonToken) daemonTokenPromise = null // daemon may still be starting; retry next call
  }
  return daemonToken ? { "X-SeaVoice-Token": daemonToken } : {}
}

/** EventSource cannot send the daemon-token header; authenticated stream routes accept it in the query. */
export async function daemonEventSourceUrl(path: string): Promise<string | null> {
  const token = (await authHeaders())["X-SeaVoice-Token"]
  if (!token) return null
  const url = new URL(path, DAEMON_BASE)
  url.searchParams.set("token", token)
  return url.toString()
}

export interface SystemPrereqs {
  ok: boolean
  gpu_name: string
  vram_total_mb?: number
  vram_free_mb?: number
  has_gpu: boolean
  vulkan_dll_present: boolean
  vulkan_build_enabled: boolean
  gpu_acceleration_ready: boolean
  bundled_runtime_root?: string | null
  vad_installed?: boolean
  vad_path?: string | null
  asr_verified_count?: number
  llama_server_installed?: boolean
  llama_server_path?: string | null
  diarizer_installed?: boolean
  lmstudio_cli_available?: boolean
  warning_message?: string | null
}

export interface HardwareInfo {
  gpu_name: string
  vram_total_mb: number
  vram_free_mb: number
  has_cuda: boolean
  has_vulkan: boolean
  recommended_quant: string
  lan_ip: string
}

export interface AudioAppSession {
  pid: number
  process_name: string
  display_name: string
  is_active: boolean
}

export interface AudioDevice {
  id: string
  name: string
  kind: "loopback" | "mic"
  is_default: boolean
}

export interface AudioTelemetry {
  channel: "you" | "them"
  rms: number
  peak: number
  dbfs?: number
  peak_dbfs?: number
  speaking: boolean
  buffer_sec: number
  max_speech_sec: number
  device_name?: string
}

export interface ActiveWindowInfo {
  title: string
  process_name: string
  matched_rule?: {
    id: string
    workspace: string
    prompt_preset: string
    target_lang: string
    translate_on_paste: boolean
  }
}

export interface LiveCue {
  id: number
  speaker: string
  original: string
  translation: string
  lang: string
  partial: boolean
  /** Client-side last-upsert time; drives silence-close of partial cues. */
  updated_at?: number
}

export interface SessionSummary {
  id: number
  title: string
  mode: string
  started: number
  ended?: number | null
  entry_count: number
  speaker_count?: number
  voice_data_bytes?: number
  duration_sec?: number
}

export interface SessionSpeaker {
  session_id: number
  speaker_id: number
  color_idx: number
  gender_hint: "auto" | "female" | "male" | string
  utterance_count: number
  total_speech_sec: number
  first_seen: number
  last_seen: number
  merged_into?: number | null
}

export interface SearchHit {
  entry: {
    id: number
    session_id: number
    ts: number
    speaker: string
    lang: string
    original: string
    translation: string
  }
  rank: number
}

export interface GlossaryPair {
  source: string
  target: string
}

export interface FallbackRoute {
  provider_id: string
  model: string
  variant?: string | null
}

export interface RouteHealthEntry {
  key: string
  provider_id: string
  model: string
  variant?: string
  fail_streak: number
  cooldown_until: number
  cooldown_kind?: string
  last_error?: string | null
  last_failure_ts?: number
  last_success_ts?: number
}

export interface PromotionRecord {
  from_provider_id: string
  from_model: string
  to_provider_id: string
  to_model: string
  ts: number
}

export interface PipelineConfig {
  asr_tier: string
  asr_provider_id: string
  asr_model: string
  asr_language: string
  translation_tier: string
  translation_provider_id: string
  translation_model: string
  fallback_provider_id?: string | null
  fallback_model?: string | null
  target_language: string
  vocabulary: string
  glossary_pairs?: GlossaryPair[]
  worker_url: string
  dictate_paste_on_you: boolean
  prompt_preset?: string
  custom_prompt?: string
  context_turns?: number
  streaming?: boolean
  privacy_mode?: boolean
  energy_threshold?: number
  fallback_chain?: FallbackRoute[]
  promote_after_failures?: number
  compute_device_mode?: "auto" | "gpu" | "cpu" | string
  diarization_enabled?: boolean
  diarization_device_mode?: "auto" | "gpu" | "cpu" | string
  diarization_sensitivity?: "low" | "balanced" | "high" | string
  live_variant_policy?: "fastest" | "balanced" | "quality" | "explicit" | string
  translation_variant?: string | null
  lookup_ref?: string | null
  retranslate_ref?: string | null
  budget_session_usd?: number | null
  budget_daily_usd?: number | null
  budget_action?: "warn" | "fallback-local" | "pause-cloud" | string
  request_timeout_ms?: number | null
  proxy_url?: string | null
  mcp_http_enabled?: boolean
}

export interface McpToolSummary {
  name: string
  title: string
  description: string
  annotations: {
    title: string
    readOnlyHint: boolean
    destructiveHint: boolean
    idempotentHint: boolean
    openWorldHint: boolean
  }
}

export interface McpInfoResponse {
  ok: boolean
  read_only: boolean
  protocol_version: string
  supported_protocol_versions: string[]
  server_version: string
  cli_path: string
  http_enabled: boolean
  http_url: string
  tool_count: number
  resource_count: number
  resource_template_count: number
  prompt_count: number
  tools: McpToolSummary[]
  configs: {
    claude_desktop: string
    cursor: string
    vscode: string
    http_streamable: string
  }
}

export interface McpSelfCheckReport {
  ok: boolean
  protocol_version: string
  server_version: string
  read_only: boolean
  tool_count: number
  resource_count: number
  resource_template_count: number
  prompt_count: number
  database_connected: boolean
  catalog_loaded: boolean
  live_attached: boolean
  checks: Array<[string, boolean]>
  issues: string[]
}

export interface CatalogMeta {
  schema_version: number
  source_url: string
  updated_at_epoch: number
  sha256: string
  etag?: string | null
  provider_count: number
  model_count: number
  type_counts: Record<string, number>
  from_cache: boolean
  last_refresh_error?: string | null
}

export interface ProviderFormField {
  key: string
  label: string
  placeholder: string
  description: string
  required: boolean
  default_value?: string | null
  options: string[]
}

export interface AccountSummary {
  id: string
  provider_id: string
  label: string
  auth_kind: "api-key" | "oauth" | "aws-sigv4" | "google-adc" | "external"
  active: boolean
  has_key: boolean
  key_hint: string
  base_url?: string | null
  auth_header_mode?: string | null
  setup_var_keys: string[]
  extra_header_keys: string[]
  default_models: { translation?: string | null; asr?: string | null; speech?: string | null }
  status: "untested" | "ok" | "error" | "invalidated" | string
  last_tested_at?: number | null
  last_latency_ms?: number | null
  last_error?: string | null
  last_error_kind?: string | null
  cooldown_until?: number | null
  oauth_rejected: boolean
  created_at: number
  updated_at: number
}

export interface OAuthPreset {
  method_id: string
  label: string
  description: string
  flow: "pkce" | "device" | "pkce-key-exchange" | string
  authorize_url?: string
  token_url?: string
  device_url?: string
}

export interface CatalogProviderItem {
  id: string
  name: string
  env: string[]
  env_detected: string[]
  doc?: string | null
  default_base_url?: string | null
  primary_protocol?: string | null
  model_types: string[]
  model_count: number
  has_free_models: boolean
  is_local: boolean
  is_custom: boolean
  is_subscription: boolean
  featured_rank?: number | null
  auth_modes: string[]
  setup_fields: ProviderFormField[]
  connected: boolean
  account_count: number
  active_account?: AccountSummary | null
}

export interface VariantOption {
  id: string
  label: string
  reasoning_effort?: string | null
  thinking_type?: string | null
  thinking_budget?: number | null
  enable_thinking?: boolean | null
}

export interface SpeedTierInfo {
  id: string
  base_model_id: string
  name: string
  faster: boolean
  service_tier: string
  cost_factor: number
}

export interface CatalogModelItem {
  id: string
  provider_id: string
  canonical_id?: string | null
  model_type: "chat" | "transcription" | "speech" | "realtime" | "embedding" | "image" | "video" | "decision" | string
  name: string
  description?: string | null
  family?: string | null
  release_date: string
  status: "active" | "alpha" | "beta" | "deprecated" | string
  input_modalities: string[]
  output_modalities: string[]
  tools_supported: boolean
  temperature?: boolean | null
  reasoning: { supported: boolean; toggle?: boolean | null; effort?: string[] | null }
  service_tiers: string[]
  limit: { context: number; input?: number | null; output: number }
  cost: {
    input: number
    output: number
    reasoning?: number | null
    audio_input?: number | null
    audio_input_unit?: string | null
    has_explicit_cost?: boolean
    has_other_modality_cost?: boolean
    cache?: { read?: number | null; write?: number | null }
    promotion?: { factor: number; until: string } | null
  }
  recommended_api?: string | null
  variants: VariantOption[]
  default_variant?: string | null
  speeds: SpeedTierInfo[]
  is_custom: boolean
}

export interface CustomModelDef {
  id: string
  name?: string | null
  model_type: string
  context_limit?: number | null
  output_limit?: number | null
  input_cost_per_million?: number | null
  output_cost_per_million?: number | null
  temperature?: boolean | null
}

export interface CustomProviderDef {
  id: string
  name: string
  protocol: string
  base_url: string
  auth_header_mode: string
  extra_headers: Record<string, string>
  extra_body?: Record<string, unknown>
  models: CustomModelDef[]
  created_at?: number
  updated_at?: number
}

export interface VerifyReport {
  ok: boolean
  provider_id: string
  model_id?: string | null
  protocol: string
  latency_ms: number
  sample_output?: string | null
  models_count?: number | null
  error?: {
    kind: string
    status?: number | null
    code?: string | null
    message: string
    fix_hint: string
    retry_after_ms?: number | null
  } | null
}

export interface ModelPrefRow {
  model_key: string
  favorite: boolean
  hidden: boolean
  last_used_at: number
  default_live_variant?: string | null
  default_quality_variant?: string | null
}

export interface UsageSummary {
  requests: number
  errors: number
  input_tokens: number
  output_tokens: number
  reasoning_tokens: number
  cache_read_tokens: number
  audio_seconds: number
  cost_usd: number
  avg_latency_ms: number
  by_provider: Array<{ provider_id: string; requests: number; cost_usd: number; total_tokens: number }>
}

export interface BudgetStatus {
  session_usd: number
  daily_usd: number
  session_cap?: number | null
  daily_cap?: number | null
  warning: boolean
  exceeded: boolean
  action: string
}

export interface VerifiedAsrModel {
  id: string
  name: string
  description: string
  architecture: string
  hf_repo: string
  revision: string
  filename: string
  wait_label: string
  accuracy_label: string
  word_error_rate?: number | null
  languages_label: string
  languages: string[]
  supports_language_detection: boolean
  accepts_language_hint: boolean
  supports_vocabulary: boolean
  streams: boolean
  expected_bytes: number
  size_bytes_on_disk: number
  vram_gb: number
  license: string
  status: "verified" | "incomplete" | "missing"
  source: "seavoice" | "hex_shared" | "custom" | "none"
  local_path?: string | null
  is_custom: boolean
  recommended_for: string[]
  incomplete_files: string[]
  issues: string[]
}

export interface FoundModel {
  path: string
  repository: string
  revision: string
  file_name: string
  bytes: number
  catalog_id?: string | null
  name: string
  architecture: string
  variant: string
  languages: string[]
  compression: string
  tensor_bytes: number
}

export interface MemorySnapshot {
  ok: boolean
  daemon_rss_mb: number
  worker_rss_mb: number
  combined_rss_mb: number
  vram_used_mb: number
  vram_free_mb: number
  vram_total_mb: number
  ceiling_warn: boolean
}

export interface BenchmarkReport {
  ok: boolean
  provider_id: string
  model: string
  target_lang: string
  avg_ms: number
  passed: number
  total: number
  results: Array<{
    source: string
    original: string
    translation?: string
    error?: string
    ms: number
    ok: boolean
  }>
}

export interface DownloadProgress {
  model_id: string
  stage: "downloading" | "verifying" | "downloaded" | "installed" | "cancelled" | "error"
  bytes_done: number
  bytes_total: number
  percent: number
  message: string
}

export interface ModelManagerItem {
  id: string
  name: string
  description: string
  category: "asr" | "translation"
  runtime: string
  architecture?: string
  quant: string
  license: string
  languages_label: string
  vram_gb: number
  expected_bytes: number
  disk_bytes: number
  status: "installed" | "downloading" | "incomplete" | "available"
  source: "seavoice" | "hex_shared" | "custom" | "catalog" | "none"
  local_path?: string | null
  loaded: boolean
  active: boolean
  can_delete: boolean
  is_custom: boolean
  issues?: string[]
}

export interface ModelManagerResponse {
  ok: boolean
  models_dir: string
  total_disk_bytes: number
  partial_bytes: number
  active_downloads: string[]
  active_asr_model: string
  loaded_asr_model?: string | null
  asr_device?: string
  active_llm_provider: string
  active_llm_model: string
  loaded_llm_model?: string | null
  llm_device?: string | null
  items: ModelManagerItem[]
}


export interface WorkerHealth {
  ok: boolean
  engine?: string
  gpu_name: string
  vram_total_mb: number
  vram_free_mb: number
  vram_used_mb?: number
  backend: string
  backend_requested?: string
  fallback_reason?: string | null
  is_gpu?: boolean
  vad_loaded?: boolean
  asr_backends?: string[]
  loaded_models?: string[]
  last_error?: string | null
  load_ms?: number | null
  ffmpeg?: boolean
  ffprobe?: boolean
}

export interface DiagnosticEvent {
  id: number
  ts: number
  level: "error" | "warn" | "info"
  source: string
  message: string
  detail?: string | null
  fix_hint?: string | null
}

export interface WorkerStatus {
  ok: boolean
  local_running: boolean
  engine?: string
  vad_loaded?: boolean
  local_pid?: number | null
  local_port?: number | null
  backend: string
  endpoint_url: string
  budget_cap_usd: number
  idle_shutdown_min: number
  reachable: boolean
  health?: WorkerHealth | null
}


export interface DiscoveredLocalModel {
  id: string
  display_name?: string | null
  owned_by?: string | null
  loaded?: boolean | null
  downloaded?: boolean | null
  quantization?: string | null
  params?: string | null
  size_bytes?: number | null
  max_context_length?: number | null
}

export interface DiscoveredLocalProvider {
  id: string
  name: string
  base_url: string
  online: boolean
  cli_available?: boolean
  latency_ms?: number | null
  models: DiscoveredLocalModel[]
  active: boolean
  active_model?: string | null
  hint: string
}

export interface LocalBootstrapResult {
  ok: boolean
  in_progress?: boolean
  gpu_worker_ready: boolean
  worker_health?: WorkerHealth | null
  lmstudio_ready: boolean
  lmstudio_model?: string
  warnings?: string[]
  config?: PipelineConfig
}

export interface LocalProvidersResponse {
  ok: boolean
  bootstrap_in_progress?: boolean
  active_tier: string
  active_provider_id: string
  active_model: string
  providers: DiscoveredLocalProvider[]
}

export interface OverlayPrefs {
  layout_mode: "wrap" | "ellipsis" | "shrink" | "rollup"
  font_size: number
  opacity: number
  theme: "sea" | "dune" | "mineral"
  mode: "day" | "dusk"
  overlay_style: "cinema" | "stream"
  display_lines: "both" | "translation" | "original"
  text_outline: boolean
  auto_hide_sec: number
  click_through: boolean
  glass_tint: number
  swap_order?: boolean
  original_color?: string
  translation_color?: string
  original_font_size?: number | null
  translation_font_size?: number | null
  original_opacity?: number | null
  translation_opacity?: number | null
  original_bg?: string
  translation_bg?: string
  overlay_x?: number | null
  overlay_y?: number | null
  overlay_w?: number | null
  overlay_h?: number | null
}

export const DEFAULT_OVERLAY_PREFS: OverlayPrefs = {
  layout_mode: "rollup",
  font_size: 20,
  opacity: 0.96,
  theme: "sea",
  mode: "dusk",
  overlay_style: "cinema",
  display_lines: "both",
  text_outline: true,
  auto_hide_sec: 6,
  click_through: false,
  glass_tint: 0.76,
  swap_order: false,
  original_color: "",
  translation_color: "",
  original_font_size: null,
  translation_font_size: null,
  original_opacity: null,
  translation_opacity: null,
  original_bg: "",
  translation_bg: "",
}


async function getJson<T>(path: string): Promise<T | null> {
  try {
    const r = await fetch(`${DAEMON_BASE}${path}`, { headers: await authHeaders() })
    if (!r.ok) return null
    return (await r.json()) as T
  } catch {
    return null
  }
}

async function postJson<T>(path: string, body: unknown): Promise<{ ok: boolean; status: number; data: T | null }> {
  try {
    const r = await fetch(`${DAEMON_BASE}${path}`, {
      method: "POST",
      headers: { "Content-Type": "application/json", ...(await authHeaders()) },
      body: JSON.stringify(body),
    })
    const data = (await r.json().catch(() => null)) as T | null
    return { ok: r.ok, status: r.status, data }
  } catch {
    return { ok: false, status: 0, data: null }
  }
}

async function requestJson<T>(
  method: string,
  path: string,
  body?: unknown,
): Promise<{ ok: boolean; status: number; data: T | null }> {
  try {
    const r = await fetch(`${DAEMON_BASE}${path}`, {
      method,
      headers: {
        ...(body !== undefined ? { "Content-Type": "application/json" } : {}),
        ...(await authHeaders()),
      },
      body: body !== undefined ? JSON.stringify(body) : undefined,
    })
    const data = (await r.json().catch(() => null)) as T | null
    return { ok: r.ok, status: r.status, data }
  } catch {
    return { ok: false, status: 0, data: null }
  }
}

export const daemon = {
  // ── Complete models.dev v2 Catalog, Vault v2, Custom Providers, Prefs & Cost ──
  catalogStatus: () =>
    getJson<{
      ok: boolean
      meta: CatalogMeta
      custom_provider_count: number
      unavailable_routes?: Array<{ provider_id: string; model: string; reason: string }>
    }>("/api/catalog/status"),
  catalogRefresh: (force = true) =>
    postJson<{
      ok: boolean
      changed?: boolean
      meta: CatalogMeta
      live_synced?: Array<{ provider_id: string; ok?: boolean; count?: number; added?: number; deprecated?: number; error?: string }>
      unavailable_routes?: Array<{ provider_id: string; model: string; reason: string }>
      error?: string
    }>("/api/catalog/refresh", { force }),
  catalogProviders: (opts?: { q?: string; modality?: string; connected?: boolean; include_subscriptions?: boolean; limit?: number; offset?: number }) => {
    const qs = new URLSearchParams()
    if (opts?.q) qs.set("q", opts.q)
    if (opts?.modality) qs.set("modality", opts.modality)
    if (opts?.connected !== undefined) qs.set("connected", String(opts.connected))
    if (opts?.include_subscriptions) qs.set("include_subscriptions", "true")
    if (opts?.limit) qs.set("limit", String(opts.limit))
    if (opts?.offset) qs.set("offset", String(opts.offset))
    return getJson<{ ok: boolean; total: number; providers: CatalogProviderItem[] }>(`/api/catalog/providers?${qs.toString()}`)
  },
  catalogProviderDetail: (id: string) =>
    getJson<{ ok: boolean; provider: CatalogProviderItem; env_detected?: string[]; accounts: AccountSummary[]; custom?: CustomProviderDef }>(
      `/api/catalog/providers/${encodeURIComponent(id)}`,
    ),
  catalogProviderModels: (id: string, opts?: { q?: string; type?: string; free?: boolean; include_deprecated?: boolean; limit?: number; offset?: number }) => {
    const qs = new URLSearchParams()
    if (opts?.q) qs.set("q", opts.q)
    if (opts?.type) qs.set("type", opts.type)
    if (opts?.free) qs.set("free", "true")
    if (opts?.include_deprecated) qs.set("include_deprecated", "true")
    if (opts?.limit) qs.set("limit", String(opts.limit))
    if (opts?.offset) qs.set("offset", String(opts.offset))
    return getJson<{ ok: boolean; total: number; models: CatalogModelItem[] }>(
      `/api/catalog/providers/${encodeURIComponent(id)}/models?${qs.toString()}`,
    )
  },
  catalogSearchModels: (opts?: { q?: string; type?: string; connected_only?: boolean; free?: boolean; include_deprecated?: boolean; voice_default_only?: boolean; limit?: number; offset?: number }) => {
    const qs = new URLSearchParams()
    if (opts?.q) qs.set("q", opts.q)
    if (opts?.type) qs.set("type", opts.type)
    if (opts?.connected_only) qs.set("connected_only", "true")
    if (opts?.free) qs.set("free", "true")
    if (opts?.include_deprecated) qs.set("include_deprecated", "true")
    if (opts?.voice_default_only !== undefined) qs.set("voice_default_only", String(opts.voice_default_only))
    if (opts?.limit) qs.set("limit", String(opts.limit))
    if (opts?.offset) qs.set("offset", String(opts.offset))
    return getJson<{ ok: boolean; total: number; models: CatalogModelItem[] }>(`/api/catalog/models/search?${qs.toString()}`)
  },
  vaultV2List: (provider_id?: string) =>
    getJson<{ ok: boolean; accounts: AccountSummary[] }>(
      provider_id ? `/api/vault/v2/accounts?provider_id=${encodeURIComponent(provider_id)}` : "/api/vault/v2/accounts",
    ),
  vaultV2Upsert: (req: {
    id?: string
    provider_id: string
    label?: string
    auth_kind?: string
    api_key?: string
    clear_key?: boolean
    base_url?: string
    auth_header_mode?: string
    setup_vars?: Record<string, string>
    extra_headers?: Record<string, string>
    default_models?: { translation?: string; asr?: string; speech?: string }
    /** Only send for NEW accounts; omit when editing so the existing active state is preserved. */
    activate?: boolean
  }) =>
    req.id
      ? requestJson<{ ok: boolean; account?: AccountSummary; error?: string }>("PATCH", `/api/vault/v2/accounts/${encodeURIComponent(req.id)}`, req)
      : postJson<{ ok: boolean; account?: AccountSummary; error?: string }>("/api/vault/v2/accounts", req),
  vaultV2Delete: (id: string) =>
    requestJson<{ ok: boolean; removed: boolean; replacement_id?: string | null; error?: string }>("DELETE", `/api/vault/v2/accounts/${encodeURIComponent(id)}`),
  vaultV2Activate: (id: string) =>
    postJson<{ ok: boolean; account?: AccountSummary; error?: string }>(`/api/vault/v2/accounts/${encodeURIComponent(id)}/activate`, {}),
  customProvidersList: () => getJson<{ ok: boolean; providers: CustomProviderDef[] }>("/api/providers/custom"),
  customProviderCreate: (def: Omit<CustomProviderDef, "created_at" | "updated_at">) =>
    postJson<{ ok: boolean; provider?: CustomProviderDef; error?: string }>("/api/providers/custom", def),
  customProviderUpdate: (id: string, def: Omit<CustomProviderDef, "created_at" | "updated_at">) =>
    requestJson<{ ok: boolean; provider?: CustomProviderDef; error?: string }>("PUT", `/api/providers/custom/${encodeURIComponent(id)}`, def),
  customProviderDelete: (id: string) =>
    requestJson<{ ok: boolean; removed: boolean }>("DELETE", `/api/providers/custom/${encodeURIComponent(id)}`),
  providerTest: (req: {
    provider_id: string
    account_id?: string
    model_id?: string
    model_type?: string
    api_key?: string
    base_url?: string
    auth_header_mode?: string
    setup_vars?: Record<string, string>
    extra_headers?: Record<string, string>
  }) => postJson<VerifyReport>("/api/providers/test", req),
  providerDiscoverModels: (req: {
    provider_id: string
    account_id?: string
    base_url?: string
    api_key?: string
    auth_header_mode?: string
    extra_headers?: Record<string, string>
  }) => postJson<{ ok: boolean; count?: number; models?: CatalogModelItem[]; error?: { message: string; fix_hint?: string } }>("/api/providers/discover-models", req),
  providersExport: () => getJson<Record<string, unknown>>("/api/providers/config/export"),
  providersImport: (cfg: Record<string, unknown>) =>
    postJson<{ ok: boolean; imported_custom_providers?: number; error?: string }>("/api/providers/config/import", cfg),
  oauthPresets: (providerId: string) =>
    getJson<{ ok: boolean; presets?: OAuthPreset[] }>(`/api/oauth/presets?provider_id=${encodeURIComponent(providerId)}`),
  oauthStart: (req: {
    provider_id: string
    method_id?: string
    label?: string
    authorize_url?: string
    token_url?: string
    client_id?: string
    scopes?: string[]
  }) =>
    postJson<{
      ok: boolean
      status?: {
        attempt_id: string
        provider_id?: string
        state: string
        authorize_url: string
        user_code?: string | null
        redirect_uri?: string | null
        error?: string | null
        account_id?: string | null
      }
      error?: string
    }>("/api/oauth/start", req),
  oauthStatus: (attempt: string) =>
    requestJson<{
      ok: boolean
      status?: {
        attempt_id: string
        state: string
        authorize_url?: string | null
        user_code?: string | null
        redirect_uri?: string | null
        error?: string | null
        account_id?: string | null
      }
      error?: string
    }>("GET", `/api/oauth/status/${encodeURIComponent(attempt)}`),
  oauthPaste: (attempt_id: string, redirect_url: string) =>
    postJson<{ ok: boolean; status?: { attempt_id: string; state: string; account_id?: string; error?: string }; error?: string }>("/api/oauth/paste", { attempt_id, redirect_url }),
  oauthCancel: (attempt: string) =>
    postJson<{ ok: boolean }>(`/api/oauth/cancel/${encodeURIComponent(attempt)}`, {}),
  modelPrefsGet: () => getJson<{ ok: boolean; prefs: ModelPrefRow[] }>("/api/models/prefs"),
  modelPrefsPut: (row: ModelPrefRow) =>
    requestJson<{ ok: boolean; pref?: ModelPrefRow }>("PUT", "/api/models/prefs", row),
  modelPrefsBulk: (prefs: ModelPrefRow[]) =>
    postJson<{ ok: boolean; updated: number }>("/api/models/prefs/bulk", { prefs }),
  usageSummary: (opts?: { session_id?: number; range?: "today" | "7d" | "30d" | "all" }) => {
    const qs = new URLSearchParams()
    if (opts?.session_id) qs.set("session_id", String(opts.session_id))
    if (opts?.range) qs.set("range", opts.range)
    return getJson<{ ok: boolean; summary: UsageSummary; budget: BudgetStatus }>(`/api/usage/summary?${qs.toString()}`)
  },
  health: () => getJson<{ ok: boolean; version: string }>("/api/health"),
  hardware: () => getJson<HardwareInfo>("/api/hardware"),
  devices: () => getJson<{ devices: AudioDevice[] }>("/api/devices"),
  audioApps: () => getJson<{ ok: boolean; apps: AudioAppSession[] }>("/api/audio/apps"),
  activeApp: () => getJson<ActiveWindowInfo>("/api/active-app"),
  qr: () => getJson<{ url: string; svg: string }>("/api/qr"),
  liveStatus: () =>
    getJson<{
      running: boolean
      paused?: boolean
      listening?: boolean
      loopback_active: boolean
      mic_active: boolean
      session_id?: number | null
      target_app?: string | null
      state_seq?: number
      asr_loaded?: boolean
      asr_model?: string | null
      asr_inferring?: boolean
      bootstrap_in_progress?: boolean
    }>("/api/live/status"),
  liveStart: (opts: {
    loopback_device?: string
    mic_device?: string
    include_mic?: boolean
    include_loopback?: boolean
    energy_threshold?: number
    vad_mode?: string
    mode?: string
    target_app?: string
  }) =>
    postJson<{
      running: boolean
      paused?: boolean
      resumed?: boolean
      loopback_active?: boolean
      mic_active?: boolean
      capture_mode?: string
      warnings?: string[]
      session_id?: number
      target_app?: string | null
      state_seq?: number
    }>("/api/live/start", opts),
  livePause: () =>
    postJson<{
      ok: boolean
      running: boolean
      paused: boolean
      session_id?: number | null
      target_app?: string | null
      state_seq?: number
    }>("/api/live/pause", {}),
  liveResume: () =>
    postJson<{
      ok: boolean
      running: boolean
      paused: boolean
      resumed_fast?: boolean
      session_id?: number | null
      target_app?: string | null
      state_seq?: number
    }>("/api/live/resume", {}),
  liveStop: () =>
    postJson<{
      running: boolean
      paused?: boolean
      session_id?: number | null
      state_seq?: number
      transcript_saved?: string | null
    }>("/api/live/stop", {}),
  systemWatchdog: () =>
    getJson<{
      ok: boolean
      healthy: boolean
      panic_count: number
      stall_count: number
      recovery_count: number
      unclean_exit_detected: boolean
      asr_inferring: boolean
      asr_infer_age_ms: number
      breakers: { pipeline: string; asr: string }
      components: Array<{
        name: string
        state: string
        age_ms: number
        panic_count: number
        stall_count: number
        recovery_count: number
        last_error?: string | null
      }>
      recent_crashes: Array<{
        seq: number
        ts_ms: number
        thread: string
        location: string
        message: string
      }>
    }>("/api/system/watchdog"),
  systemRecover: (hard = false) =>
    postJson<{
      ok: boolean
      hard: boolean
      actions: string[]
      reloaded_model?: string | null
    }>("/api/system/recover", { hard }),
  liveSummarize: (target_lang?: string) =>
    postJson<{ ok: boolean; line_count?: number; model?: string; summary?: string; error?: string }>(
      "/api/live/summarize",
      target_lang ? { target_lang } : {},
    ),
  sessionEntries: (id: number) =>
    getJson<{
      ok: boolean
      session_id: number
      entries: Array<{
        id: number
        ts: number
        speaker: string
        speaker_id?: number | null
        lang: string
        original: string
        translation: string
      }>
    }>(`/api/sessions/${id}/entries`),
  publishCue: (cue: LiveCue) => postJson<unknown>("/api/publish", cue),
  state: () =>
    getJson<{
      lines: LiveCue[]
      reset_gen?: number
      state_seq?: number
      running?: boolean
      paused?: boolean
      listening?: boolean
      session_id?: number | null
      target_app?: string | null
      asr_loaded?: boolean
      asr_model?: string | null
      asr_inferring?: boolean
      bootstrap_in_progress?: boolean
      watchdog_panic_count?: number
    }>("/api/state"),
  sessions: () => getJson<{ sessions: SessionSummary[]; active_session_id?: number | null }>("/api/sessions"),
  renameSession: async (id: number, title: string) => {
    try {
      const r = await fetch(`${DAEMON_BASE}/api/sessions/${id}`, {
        method: "PATCH",
        headers: { "Content-Type": "application/json", ...(await authHeaders()) },
        body: JSON.stringify({ title }),
      })
      const data = (await r.json().catch(() => null)) as { ok: boolean; error?: string } | null
      return { ok: r.ok && Boolean(data?.ok), status: r.status, data }
    } catch {
      return { ok: false, status: 0, data: null }
    }
  },
  deleteSession: async (id: number) => {
    try {
      const r = await fetch(`${DAEMON_BASE}/api/sessions/${id}`, {
        method: "DELETE",
        headers: await authHeaders(),
      })
      const data = (await r.json().catch(() => null)) as { ok: boolean; error?: string } | null
      return { ok: r.ok && Boolean(data?.ok), status: r.status, data }
    } catch {
      return { ok: false, status: 0, data: null }
    }
  },
  pruneSessions: (req: { empty_only?: boolean; older_than_days?: number; voice_only?: boolean }) =>
    postJson<{ ok: boolean; sessions_deleted?: number; prototypes_deleted?: number; error?: string }>(
      "/api/sessions/prune",
      req,
    ),
  clearSessionVoiceData: async (id: number) => {
    try {
      const r = await fetch(`${DAEMON_BASE}/api/sessions/${id}/voice-data`, {
        method: "DELETE",
        headers: await authHeaders(),
      })
      const data = (await r.json().catch(() => null)) as { ok: boolean; prototypes_deleted?: number; error?: string } | null
      return { ok: r.ok && Boolean(data?.ok), status: r.status, data }
    } catch {
      return { ok: false, status: 0, data: null }
    }
  },
  sessionSpeakers: (id: number) =>
    getJson<{ ok: boolean; session_id: number; speakers: SessionSpeaker[] }>(`/api/sessions/${id}/speakers`),
  updateSessionSpeaker: async (id: number, speaker_id: number, patch: { gender_hint?: string; color_idx?: number }) => {
    try {
      const r = await fetch(`${DAEMON_BASE}/api/sessions/${id}/speakers/${speaker_id}`, {
        method: "PATCH",
        headers: { "Content-Type": "application/json", ...(await authHeaders()) },
        body: JSON.stringify(patch),
      })
      const data = (await r.json().catch(() => null)) as { ok: boolean; speakers?: SessionSpeaker[]; error?: string } | null
      return { ok: r.ok && Boolean(data?.ok), status: r.status, data }
    } catch {
      return { ok: false, status: 0, data: null }
    }
  },
  mergeSessionSpeakers: (id: number, from_speaker_id: number, into_speaker_id: number) =>
    postJson<{ ok: boolean; moved_entries?: number; speakers?: SessionSpeaker[]; error?: string }>(
      `/api/sessions/${id}/speakers/merge`,
      { from_speaker_id, into_speaker_id },
    ),
  exportSession: (id: number, format: "srt" | "vtt" | "ass" | "jsonl" | "txt" | "md", speakers = false) =>
    getJson<{ content: string }>(`/api/sessions/${id}/export?format=${format}${speakers ? "&speakers=1" : ""}`),
  searchBm25: (q: string) => getJson<{ hits: SearchHit[] }>(`/api/search?q=${encodeURIComponent(q)}`),
  vaultList: () => getJson<{ connected: string[] }>("/api/vault/providers"),
  vaultConnect: (cred: { provider_id: string; api_key: string; base_url?: string; default_model?: string }) =>
    postJson<{ ok: boolean; error?: string }>("/api/vault/connect", cred),
  vaultRemove: async (id: string) => {
    try {
      const r = await fetch(`${DAEMON_BASE}/api/vault/providers/${encodeURIComponent(id)}`, { method: "DELETE", headers: await authHeaders() })
      return r.ok
    } catch {
      return false
    }
  },
  translate: (req: {
    provider_id: string
    model?: string
    text: string
    source_lang?: string
    target_lang: string
    publish?: boolean
  }) => postJson<{ ok: boolean; translation?: string; error?: string }>("/api/translate", req),
  ankiTest: (url = "http://127.0.0.1:8765") =>
    postJson<{ ok: boolean; version?: number; error?: string }>("/api/anki/test", { url }),
  ankiAdd: (req: { original: string; translation: string; deck?: string; model?: string; url?: string }) =>
    postJson<{ ok: boolean; note_id?: number; error?: string }>("/api/anki/add", req),
  mcpInfo: () => getJson<McpInfoResponse>("/api/mcp/info"),
  mcpHttpToggle: (enabled: boolean) =>
    postJson<{ ok: boolean; http_enabled?: boolean; error?: string }>("/api/mcp/http-toggle", { enabled }),
  mcpSelfCheck: () => postJson<McpSelfCheckReport>("/api/mcp/self-check", {}),
  pipelineGet: () => getJson<PipelineConfig>("/api/pipeline/config"),
  pipelineSet: (cfg: PipelineConfig) => postJson<{ ok: boolean; config?: PipelineConfig; error?: string }>("/api/pipeline/config", cfg),
  modelsCatalog: () =>
    getJson<{ models: Array<{ id: string; installed: boolean; size_bytes: number }> }>("/api/models/catalog"),
  modelsManager: () => getJson<ModelManagerResponse>("/api/models/manager"),
  modelDownload: (model_id: string) =>
    postJson<{ ok: boolean; started?: string; error?: string }>("/api/models/download", { model_id }),
  modelDownloadUrl: (req: { url: string; name?: string; category?: "translation" | "asr"; quant?: string }) =>
    postJson<{ ok: boolean; started?: string; category?: string; filename?: string; error?: string }>(
      "/api/models/download-url",
      req,
    ),
  modelImportLlm: (path?: string) =>
    postJson<{ ok: boolean; cancelled?: boolean; model?: { id: string; file_path: string; quant: string; size_bytes: number }; error?: string }>(
      "/api/models/import-llm",
      path ? { path } : {},
    ),
  modelDeleteLocal: (id: string) =>
    requestJson<{ ok: boolean; id?: string; freed_bytes?: number; error?: string }>(
      "DELETE",
      `/api/models/local/${encodeURIComponent(id)}`,
    ),
  modelsOpenFolder: () => postJson<{ ok: boolean; path?: string }>("/api/models/open-folder", {}),
  modelsCleanPartials: () =>
    postJson<{ ok: boolean; removed?: number; freed_bytes?: number }>("/api/models/clean-partials", {}),
  modelCancel: (model_id: string) =>
    postJson<{ ok: boolean; cancelled?: boolean }>(`/api/models/cancel/${encodeURIComponent(model_id)}`, {}),
  audioDuck: (duck: boolean) => postJson<{ ok: boolean; ducking?: boolean }>("/api/audio/duck", { duck }),
  autostartGet: () => getJson<{ ok: boolean; enabled: boolean }>("/api/system/autostart"),
  autostartSet: (enabled: boolean) =>
    postJson<{ ok: boolean; enabled?: boolean; error?: string }>("/api/system/autostart", { enabled }),
  llmStatus: () =>
    getJson<{
      ok: boolean
      running: boolean
      port?: number | null
      base_url?: string | null
      model_id?: string | null
      ngl?: number | null
      device?: string | null
      fallback_reason?: string | null
      llama_server_found: boolean
      llama_server_path?: string | null
    }>("/api/llm/status"),
  llmStart: (model_id: string, gguf_path?: string, activate = true) =>
    postJson<{
      ok: boolean
      ready?: boolean
      model_id?: string
      port?: number
      ngl?: number | null
      device?: string | null
      fallback_reason?: string | null
      base_url?: string
      activated?: boolean
      config?: PipelineConfig | null
      error?: string
    }>("/api/llm/start", {
      model_id,
      gguf_path,
      activate,
    }),
  llmStop: () => postJson<{ ok: boolean; stopped?: boolean }>("/api/llm/stop", {}),
  systemPickFile: () =>
    postJson<{ ok: boolean; picked?: boolean; path?: string; error?: string }>("/api/system/pick-file", {}),
  pipelineDiagnostics: () =>
    getJson<{
      ok: boolean
      asr_ready: boolean
      asr_loaded?: boolean
      asr_model?: string | null
      asr_inferring?: boolean
      bootstrap_in_progress?: boolean
      translation_ready: boolean
      local_worker_running: boolean
      llm_running: boolean
      connected_providers: string[]
      last_error?: string | null
      hint: string
      last_asr_elapsed_ms?: number
      last_translate_ms?: number
      last_translate_ttft_ms?: number
      translate_cache_hits?: number
      translate_cache_misses?: number
      panic_count?: number
      stall_count?: number
      recovery_count?: number
      unclean_exit_detected?: boolean
      config_gen?: number
      promote_after_failures?: number
      primary_fail_streak?: number
      promotions_count?: number
      last_promotion?: PromotionRecord | null
      promotion_history?: PromotionRecord[]
      live_pending_count?: number
      queue_depth?: number
      cooldown_skips?: number
      failover_hops?: number
      route_health?: RouteHealthEntry[]
    }>("/api/pipeline/diagnostics"),
  localProviders: (opts?: { lmstudio_url?: string; ollama_url?: string; custom_url?: string; force?: boolean }) => {
    const qs = new URLSearchParams()
    if (opts?.lmstudio_url) qs.set("lmstudio_url", opts.lmstudio_url)
    if (opts?.ollama_url) qs.set("ollama_url", opts.ollama_url)
    if (opts?.custom_url) qs.set("custom_url", opts.custom_url)
    if (opts?.force) qs.set("force", "true")
    const suffix = qs.toString() ? `?${qs.toString()}` : ""
    return getJson<LocalProvidersResponse>(`/api/local/providers${suffix}`)
  },
  localProviderConnect: (req: {
    provider_id: string
    base_url?: string
    model: string
    api_key?: string
    auto_load?: boolean
  }) =>
    postJson<{
      ok: boolean
      provider_id?: string
      base_url?: string
      model?: string
      loaded?: boolean
      device?: string | null
      warning?: string | null
      config?: PipelineConfig
      error?: string
    }>("/api/local/providers/connect", req),
  localProviderUnload: (req: { provider_id: string; model?: string }) =>
    postJson<{ ok: boolean; unloaded?: string; error?: string }>("/api/local/providers/unload", req),
  localBootstrap: (req?: {
    asr_model?: string
    llm_model?: string
    start_gpu_worker?: boolean
    start_lmstudio?: boolean
  }) => postJson<LocalBootstrapResult>("/api/local/bootstrap", req ?? {}),
  asrLoad: (model_id: string) =>
    postJson<{ ok: boolean; outputs?: Record<string, unknown>; config?: PipelineConfig; error?: string }>(
      "/api/asr/load",
      { model_id },
    ),
  asrUnload: (model_id?: string) =>
    postJson<{ ok: boolean; outputs?: Record<string, unknown>; error?: string }>("/api/asr/unload", {
      model_id,
    }),
  modelsVerify: (lang?: string) =>
    getJson<{
      ok: boolean
      active_model: string
      top_choices?: Array<{ id: string; kind: string }>
      models: VerifiedAsrModel[]
    }>(lang ? `/api/models/verify?lang=${encodeURIComponent(lang)}` : "/api/models/verify"),
  modelsFound: () => getJson<{ ok: boolean; found: FoundModel[] }>("/api/models/found"),
  modelsAddFile: (path?: string) =>
    postJson<{ ok: boolean; cancelled?: boolean; model?: { id: string; name: string }; models?: VerifiedAsrModel[]; error?: string }>(
      "/api/models/add-file",
      path ? { path } : {},
    ),
  modelsDeleteCustom: async (id: string) => {
    try {
      const r = await fetch(`${DAEMON_BASE}/api/models/custom/${encodeURIComponent(id)}`, { method: "DELETE", headers: await authHeaders() })
      return (await r.json().catch(() => null)) as { ok: boolean; freed_bytes?: number; models?: VerifiedAsrModel[]; error?: string } | null
    } catch {
      return null
    }
  },
  modelsRepair: (model_id: string, action: "clean" | "download" | "delete" = "clean") =>
    postJson<{
      ok: boolean
      removed?: number
      freed_bytes?: number
      downloading?: boolean
      models?: VerifiedAsrModel[]
      error?: string
    }>("/api/models/repair", { model_id, action }),
  translateBenchmark: (target_lang?: string) =>
    postJson<BenchmarkReport>("/api/translate/benchmark", target_lang ? { target_lang } : {}),
  systemMemory: () => getJson<MemorySnapshot>("/api/system/memory"),
  systemPrereqs: () => getJson<SystemPrereqs>("/api/system/prereqs"),
  verifyRuntime: () =>
    postJson<{
      ok: boolean
      compute_device_mode?: string
      asr_loaded?: boolean
      asr_backend?: string
      asr_backend_requested?: string
      asr_is_gpu?: boolean
      asr_device_name?: string
      asr_fallback_reason?: string | null
      vad_ready?: boolean
      vad_error?: string | null
      llama_server_ready?: boolean
      diarizer_assets_present?: boolean
      diarizer_loaded?: boolean
      diarizer_backend?: string
      diarizer_fallback_reason?: string | null
      diarizer_error?: string | null
      diarizer_last_embed_ms?: number
      runtime?: SystemPrereqs
    }>("/api/system/verify-runtime", {}),
  workerRestart: () =>
    postJson<{ ok: boolean; endpoint_url?: string; health?: WorkerHealth | null; error?: string }>(
      "/api/worker/restart",
      {},
    ),
  liveClear: () => postJson<{ ok: boolean }>("/api/live/clear", {}),
  retranslateLine: (req: {
    id: number
    preset?: "anime" | "daily" | "esports" | "technical" | "custom"
    target_lang?: string
    provider_id?: string
    model?: string
  }) =>
    postJson<{
      ok: boolean
      id?: number
      translation?: string
      elapsed_ms?: number
      provider_id?: string
      model?: string
      preset?: string
      error?: string
    }>("/api/live/retranslate", req),
  liveExport: (format: "srt" | "vtt" | "ass" | "jsonl" | "txt") =>
    getJson<{ ok: boolean; format: string; count: number; content: string }>(
      `/api/live/export?format=${encodeURIComponent(format)}`,
    ),
  lookupWord: (req: { word: string; context: string; source_lang?: string; target_lang?: string }) =>
    postJson<{
      ok: boolean
      cached?: boolean
      error?: string
      entry?: {
        word: string
        lemma: string
        pronunciation: string
        part_of_speech: string
        meaning: string
        context_translation: string
        example: string
      }
    }>("/api/lookup", req),
  diagnosticsLogs: () => getJson<{ ok: boolean; error_count: number; events: DiagnosticEvent[] }>("/api/diagnostics/logs"),
  diagnosticsClear: () => postJson<{ ok: boolean }>("/api/diagnostics/clear", {}),
  overlayPrefsGet: () => getJson<OverlayPrefs>("/api/overlay/prefs"),
  overlayPrefsSet: (prefs: OverlayPrefs) => postJson<{ ok: boolean; prefs?: OverlayPrefs }>("/api/overlay/prefs", prefs),
  workerStatus: () => getJson<WorkerStatus>("/api/worker/status"),
}

/**
 * Open an external URL in the user's default browser via a Tauri command.
 * WebView2 blocks `window.open` for external links, so prefer the native
 * shell handler and fall back to `window.open` only in standalone preview.
 */
export async function openExternalUrl(url: string): Promise<boolean> {
  if (!/^https?:\/\//i.test(url)) return false
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (win.__TAURI_INTERNALS__?.invoke) {
    try {
      await win.__TAURI_INTERNALS__.invoke("open_external_url", { url })
      return true
    } catch {
      return false
    }
  }
  try {
    window.open(url, "_blank", "noopener,noreferrer")
    return true
  } catch {
    return false
  }
}

export async function toggleTauriOverlay(): Promise<boolean> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (win.__TAURI_INTERNALS__?.invoke) {
    return Boolean(await win.__TAURI_INTERNALS__.invoke("toggle_overlay"))
  }
  window.open("/overlay.html", "seavoice-overlay", "width=920,height=190")
  return true
}

export async function setTauriOverlayVisible(visible: boolean): Promise<boolean> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (win.__TAURI_INTERNALS__?.invoke) {
    return Boolean(await win.__TAURI_INTERNALS__.invoke("set_overlay_visible", { visible }))
  }
  if (visible) {
    window.open("/overlay.html", "seavoice-overlay", "width=920,height=190")
  }
  return visible
}

export async function setTauriOverlayGeometry(style: "cinema" | "stream"): Promise<boolean> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (win.__TAURI_INTERNALS__?.invoke) {
    return Boolean(await win.__TAURI_INTERNALS__.invoke("set_overlay_style_geometry", { style }))
  }
  return true
}

export async function setTauriOverlayClickthrough(enabled: boolean): Promise<boolean> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (win.__TAURI_INTERNALS__?.invoke) {
    return Boolean(await win.__TAURI_INTERNALS__.invoke("set_overlay_clickthrough", { enabled }))
  }
  return enabled
}

export async function resetTauriOverlayPosition(): Promise<boolean> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (win.__TAURI_INTERNALS__?.invoke) {
    return Boolean(await win.__TAURI_INTERNALS__.invoke("reset_overlay_position"))
  }
  return true
}

export interface OverlayBounds {
  x: number
  y: number
  w: number
  h: number
}

export interface ShutdownSummary {
  listening: boolean
  overlay_visible: boolean
  active_downloads: number
  asr_model?: string | null
  vad_loaded: boolean
  llama_server_running: boolean
  lmstudio_model_loaded_by_us?: string | null
  lmstudio_server_started_by_us: boolean
}

export async function markExitHandlerReady(): Promise<void> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (!win.__TAURI_INTERNALS__?.invoke) return
  try {
    await win.__TAURI_INTERNALS__.invoke("mark_exit_handler_ready")
  } catch {
    /* ignore in standalone preview */
  }
}

export async function getShutdownSummary(): Promise<ShutdownSummary | null> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (!win.__TAURI_INTERNALS__?.invoke) return null
  try {
    return (await win.__TAURI_INTERNALS__.invoke("get_shutdown_summary")) as ShutdownSummary
  } catch {
    return null
  }
}

export async function quitAppCompletely(): Promise<boolean> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (!win.__TAURI_INTERNALS__?.invoke) return false
  try {
    return Boolean(await win.__TAURI_INTERNALS__.invoke("quit_app_completely"))
  } catch {
    return false
  }
}

export async function getTauriOverlayBounds(): Promise<OverlayBounds | null> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (!win.__TAURI_INTERNALS__?.invoke) return null
  try {
    return (await win.__TAURI_INTERNALS__.invoke("get_overlay_bounds")) as OverlayBounds
  } catch {
    return null
  }
}

export async function setTauriOverlayBounds(bounds: OverlayBounds, save = false): Promise<boolean> {
  const win = window as unknown as {
    __TAURI_INTERNALS__?: { invoke: (cmd: string, args?: Record<string, unknown>) => Promise<unknown> }
  }
  if (!win.__TAURI_INTERNALS__?.invoke) return false
  try {
    return Boolean(
      await win.__TAURI_INTERNALS__.invoke("set_overlay_bounds", {
        x: bounds.x,
        y: bounds.y,
        w: bounds.w,
        h: bounds.h,
        save,
      }),
    )
  } catch {
    return false
  }
}

// ── Shared Single-Socket SSE Multiplexer (`/api/stream`) ──
// Keeps EXACTLY ONE EventSource open per WebView window regardless of how many
// workspaces/panels subscribe, preventing HTTP/1.1 6-socket pool starvation.
export type DaemonStreamKind = "subtitle" | "telemetry" | "progress" | "provider"

type StreamListener = (data: string) => void
type OpenListener = () => void

let sharedEs: EventSource | null = null
const streamListeners: Record<DaemonStreamKind, Set<StreamListener>> = {
  subtitle: new Set(),
  telemetry: new Set(),
  progress: new Set(),
  provider: new Set(),
}
const openListeners = new Set<OpenListener>()

function totalStreamSubscribers(): number {
  return (
    streamListeners.subtitle.size +
    streamListeners.telemetry.size +
    streamListeners.progress.size +
    streamListeners.provider.size +
    openListeners.size
  )
}

let streamGeneration = 0
let streamStarting = false

function ensureSharedStream() {
  if (sharedEs || streamStarting || totalStreamSubscribers() === 0) return
  streamStarting = true
  const generation = ++streamGeneration
  void daemonEventSourceUrl("/api/stream")
    .then((url) => {
      if (!url || generation !== streamGeneration || totalStreamSubscribers() === 0) return
      const es = new EventSource(url)
      sharedEs = es
      es.onopen = () => {
        for (const fn of openListeners) {
          try {
            fn()
          } catch {
            /* isolate listener error */
          }
        }
      }
      for (const kind of ["subtitle", "telemetry", "progress", "provider"] as const) {
        es.addEventListener(kind, (ev) => {
          const msg = (ev as MessageEvent<string>).data
          for (const fn of streamListeners[kind]) {
            try {
              fn(msg)
            } catch {
              /* isolate listener error */
            }
          }
        })
      }
    })
    .catch(() => {
      /* daemon offline / preview mode */
    })
    .finally(() => {
      if (generation === streamGeneration) streamStarting = false
    })
}

function maybeCloseSharedStream() {
  if (totalStreamSubscribers() === 0) {
    // Invalidate a pending token lookup too, so it cannot open an orphan EventSource.
    streamGeneration++
    streamStarting = false
    sharedEs?.close()
    sharedEs = null
  }
}

export function subscribeDaemonEvent(kind: DaemonStreamKind, listener: StreamListener): () => void {
  streamListeners[kind].add(listener)
  ensureSharedStream()
  return () => {
    streamListeners[kind].delete(listener)
    maybeCloseSharedStream()
  }
}

export function onDaemonStreamOpen(listener: OpenListener): () => void {
  openListeners.add(listener)
  ensureSharedStream()
  return () => {
    openListeners.delete(listener)
    maybeCloseSharedStream()
  }
}
