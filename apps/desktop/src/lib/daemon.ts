/**
 * Typed live client for SeaVoice Engine Daemon (http://127.0.0.1:8787) + Tauri v2 IPC.
 * Gracefully degrades when running standalone UI preview without daemon running.
 */

export const DAEMON_BASE = "http://127.0.0.1:8787"

export interface SystemPrereqs {
  ok: boolean
  gpu_name: string
  has_gpu: boolean
  vulkan_dll_present: boolean
  vulkan_sdk_installed: boolean
  vulkan_sdk_path?: string | null
  vulkan_build_enabled: boolean
  gpu_acceleration_ready: boolean
  winget_available: boolean
  installer_downloaded: boolean
  installer_path?: string | null
  partial_bytes: number
  official_url: string
  warning_message?: string | null
  winget_command: string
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
}

export interface SessionSummary {
  id: number
  title: string
  mode: string
  started: number
  ended?: number | null
  entry_count: number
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
  worker_url: string
  dictate_paste_on_you: boolean
  prompt_preset?: string
  custom_prompt?: string
  context_turns?: number
  streaming?: boolean
  privacy_mode?: boolean
  energy_threshold?: number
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
  stage: "downloading" | "verifying" | "installed" | "cancelled" | "error"
  bytes_done: number
  bytes_total: number
  percent: number
  message: string
}

export interface OcrRegionResult {
  ok: boolean
  changed?: boolean
  ocr_text?: string
  translation?: string
  elapsed_ms?: number
  error?: string
}

export interface WorkerHealth {
  ok: boolean
  engine?: string
  gpu_name: string
  vram_total_mb: number
  vram_free_mb: number
  vram_used_mb?: number
  backend: string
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
  python_path?: string | null
  backend: string
  endpoint_url: string
  budget_cap_usd: number
  idle_shutdown_min: number
  reachable: boolean
  health?: WorkerHealth | null
}

export interface ColabBootstrap {
  token: string
  idle_minutes: number
  colab_url: string
  bootstrap_script: string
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
}

export interface DictateStatus {
  ok: boolean
  hotkey_armed: boolean
  shortcut: string
  dictating: boolean
  paste_on_you: boolean
}

async function getJson<T>(path: string): Promise<T | null> {
  try {
    const r = await fetch(`${DAEMON_BASE}${path}`)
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
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify(body),
    })
    const data = (await r.json().catch(() => null)) as T | null
    return { ok: r.ok, status: r.status, data }
  } catch {
    return { ok: false, status: 0, data: null }
  }
}

export const daemon = {
  health: () => getJson<{ ok: boolean; version: string }>("/api/health"),
  hardware: () => getJson<HardwareInfo>("/api/hardware"),
  devices: () => getJson<{ devices: AudioDevice[] }>("/api/devices"),
  audioApps: () => getJson<{ ok: boolean; apps: AudioAppSession[] }>("/api/audio/apps"),
  activeApp: () => getJson<ActiveWindowInfo>("/api/active-app"),
  qr: () => getJson<{ url: string; svg: string }>("/api/qr"),
  liveStatus: () =>
    getJson<{
      running: boolean
      loopback_active: boolean
      mic_active: boolean
      session_id?: number
      target_app?: string | null
    }>("/api/live/status"),
  liveStart: (opts: {
    loopback_device?: string
    mic_device?: string
    include_mic?: boolean
    vad_mode?: string
    mode?: string
    target_app?: string
  }) => postJson<{ running: boolean; warnings?: string[]; session_id?: number; target_app?: string | null }>("/api/live/start", opts),
  liveStop: () => postJson<{ running: boolean; transcript_saved?: string | null }>("/api/live/stop", {}),
  liveSummarize: (target_lang?: string) =>
    postJson<{ ok: boolean; line_count?: number; model?: string; summary?: string; error?: string }>(
      "/api/live/summarize",
      target_lang ? { target_lang } : {},
    ),
  sessionEntries: (id: number) =>
    getJson<{
      ok: boolean
      session_id: number
      entries: Array<{ id: number; ts: number; speaker: string; lang: string; original: string; translation: string }>
    }>(`/api/sessions/${id}/entries`),
  publishCue: (cue: LiveCue) => postJson<unknown>("/api/publish", cue),
  state: () => getJson<{ lines: LiveCue[] }>("/api/state"),
  sessions: () => getJson<{ sessions: SessionSummary[] }>("/api/sessions"),
  exportSession: (id: number, format: "srt" | "md") =>
    getJson<{ content: string }>(`/api/sessions/${id}/export?format=${format}`),
  searchBm25: (q: string) => getJson<{ hits: SearchHit[] }>(`/api/search?q=${encodeURIComponent(q)}`),
  vaultList: () => getJson<{ connected: string[] }>("/api/vault/providers"),
  vaultConnect: (cred: { provider_id: string; api_key: string; base_url?: string; default_model?: string }) =>
    postJson<{ ok: boolean; error?: string }>("/api/vault/connect", cred),
  vaultRemove: async (id: string) => {
    try {
      const r = await fetch(`${DAEMON_BASE}/api/vault/providers/${encodeURIComponent(id)}`, { method: "DELETE" })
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
  dictatePaste: (req: { text: string; translate?: boolean; provider_id?: string; target_lang?: string }) =>
    postJson<{ ok: boolean; pasted?: string; error?: string }>("/api/dictate/paste", req),
  ankiTest: (url = "http://127.0.0.1:8765") =>
    postJson<{ ok: boolean; version?: number; error?: string }>("/api/anki/test", { url }),
  ankiAdd: (req: { original: string; translation: string; deck?: string; model?: string; url?: string }) =>
    postJson<{ ok: boolean; note_id?: number; error?: string }>("/api/anki/add", req),
  pipelineGet: () => getJson<PipelineConfig>("/api/pipeline/config"),
  pipelineSet: (cfg: PipelineConfig) => postJson<{ ok: boolean; config?: PipelineConfig }>("/api/pipeline/config", cfg),
  modelsCatalog: () =>
    getJson<{ models: Array<{ id: string; installed: boolean; size_bytes: number }> }>("/api/models/catalog"),
  modelDownload: (model_id: string) =>
    postJson<{ ok: boolean; started?: string; error?: string }>("/api/models/download", { model_id }),
  modelCancel: (model_id: string) =>
    postJson<{ ok: boolean; cancelled?: boolean }>(`/api/models/cancel/${encodeURIComponent(model_id)}`, {}),
  ocrRegion: (req: {
    x: number
    y: number
    width: number
    height: number
    engine?: string
    multimodal_context?: boolean
    source_lang?: string
    target_lang?: string
    translate?: boolean
    force?: boolean
  }) => postJson<OcrRegionResult>("/api/ocr/region", req),
  ocrPickRegion: () =>
    postJson<{ ok: boolean; picked?: boolean; x?: number; y?: number; width?: number; height?: number; error?: string }>(
      "/api/ocr/pick-region",
      {},
    ),
  audioDuck: (duck: boolean) => postJson<{ ok: boolean; ducking?: boolean }>("/api/audio/duck", { duck }),
  autostartGet: () => getJson<{ ok: boolean; enabled: boolean }>("/api/system/autostart"),
  autostartSet: (enabled: boolean) =>
    postJson<{ ok: boolean; enabled?: boolean; error?: string }>("/api/system/autostart", { enabled }),
  llmStatus: () =>
    getJson<{ ok: boolean; running: boolean; port?: number | null; model_id?: string | null; llama_server_found: boolean }>(
      "/api/llm/status",
    ),
  llmStart: (model_id: string, gguf_path?: string) =>
    postJson<{ ok: boolean; port?: number; base_url?: string; error?: string }>("/api/llm/start", {
      model_id,
      gguf_path,
    }),
  llmStop: () => postJson<{ ok: boolean; stopped?: boolean }>("/api/llm/stop", {}),
  workerProvision: (req: { backend: string; gpu_type?: string; endpoint_url?: string }) =>
    postJson<{ ok: boolean; endpoint_url?: string; error?: string }>("/api/worker/provision", req),
  systemPickFile: () =>
    postJson<{ ok: boolean; picked?: boolean; path?: string; error?: string }>("/api/system/pick-file", {}),
  pipelineDiagnostics: () =>
    getJson<{
      ok: boolean
      asr_ready: boolean
      translation_ready: boolean
      local_worker_running: boolean
      llm_running: boolean
      connected_providers: string[]
      last_error?: string | null
      hint: string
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
      model?: string
      loaded?: boolean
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
      const r = await fetch(`${DAEMON_BASE}/api/models/custom/${encodeURIComponent(id)}`, { method: "DELETE" })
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
  installVulkan: (action: "download" | "launch" | "winget" | "open_url" = "download") =>
    postJson<{ ok: boolean; downloading?: boolean; launched?: string; opened?: string; mode?: string; error?: string }>(
      "/api/system/install-vulkan",
      { action },
    ),
  workerRestart: () =>
    postJson<{ ok: boolean; endpoint_url?: string; health?: WorkerHealth | null; error?: string }>(
      "/api/worker/restart",
      {},
    ),
  liveClear: () => postJson<{ ok: boolean }>("/api/live/clear", {}),
  liveExport: (format: "srt" | "vtt" | "jsonl" | "txt") =>
    getJson<{ ok: boolean; format: string; count: number; content: string }>(
      `/api/live/export?format=${encodeURIComponent(format)}`,
    ),
  diagnosticsLogs: () => getJson<{ ok: boolean; error_count: number; events: DiagnosticEvent[] }>("/api/diagnostics/logs"),
  diagnosticsClear: () => postJson<{ ok: boolean }>("/api/diagnostics/clear", {}),
  overlayPrefsGet: () => getJson<OverlayPrefs>("/api/overlay/prefs"),
  overlayPrefsSet: (prefs: OverlayPrefs) => postJson<{ ok: boolean; prefs?: OverlayPrefs }>("/api/overlay/prefs", prefs),
  installRuntime: (runtime: "htdemucs-weights" | "llama-server" | "musetalk-weights") =>
    postJson<{ ok: boolean; started?: string; error?: string }>("/api/models/install-runtime", { runtime }),
  mediaFileUrl: (filePath: string) => `${DAEMON_BASE}/api/media/file?path=${encodeURIComponent(filePath)}`,
  ocrLoopStart: (req: {
    x: number
    y: number
    width: number
    height: number
    interval_ms: number
    source_lang: string
    target_lang: string
    translate: boolean
    publish_overlay: boolean
  }) => postJson<{ ok: boolean; running?: boolean; interval_ms?: number }>("/api/ocr/loop/start", req),
  ocrLoopStop: () => postJson<{ ok: boolean; stopped?: boolean }>("/api/ocr/loop/stop", {}),
  ocrLoopStatus: () =>
    getJson<{ running: boolean; frames_checked: number; hits_emitted: number }>("/api/ocr/loop/status"),
  dubTranslateCues: (req: {
    cues: Array<{ index: number; start_sec: number; end_sec: number; original_text: string }>
    target_lang: string
    strategy?: string
    provider_id?: string
  }) =>
    postJson<{
      ok: boolean
      strategy?: string
      cues?: Array<{ index: number; translated_text: string }>
      warnings?: string[]
    }>("/api/dub/translate-cues", req),
  meetingsSummarize: (session_id: number) =>
    postJson<{ ok: boolean; title?: string; summary?: string; source?: string; error?: string }>(
      "/api/meetings/summarize",
      { session_id },
    ),
  ttsSpeak: (req: { text: string; provider_id?: string; voice?: string; rate?: number }) =>
    postJson<{ ok: boolean; provider?: string; mime?: string; audio_b64?: string; error?: string }>(
      "/api/tts/speak",
      req,
    ),
  workerStatus: () => getJson<WorkerStatus>("/api/worker/status"),
  workerStart: (port?: number) =>
    postJson<{ ok: boolean; endpoint_url?: string; port?: number; health?: WorkerHealth | null; error?: string }>(
      "/api/worker/start",
      port ? { port } : {},
    ),
  workerStop: () => postJson<{ ok: boolean; stopped_local?: boolean }>("/api/worker/stop", {}),
  workerConnect: (req: {
    backend: string
    endpoint_url: string
    auth_token?: string
    budget_cap_usd?: number
    idle_shutdown_min?: number
  }) =>
    postJson<{ ok: boolean; reachable?: boolean; endpoint_url?: string; health?: WorkerHealth | null; error?: string }>(
      "/api/worker/connect",
      req,
    ),
  workerColabBootstrap: (idleMin = 10) => getJson<ColabBootstrap>(`/api/worker/colab-bootstrap?idle_min=${idleMin}`),
  dictateStatus: () => getJson<DictateStatus>("/api/dictate/status"),
  dictateHotkeyToggle: (opts?: { enable?: boolean; mode?: "hold" | "tap"; middle_mouse?: boolean }) =>
    postJson<{ ok: boolean; hotkey_armed?: boolean; mode?: string; shortcut?: string; error?: string }>(
      "/api/dictate/hotkey/toggle",
      opts ?? {},
    ),
  workerJob: (req: { worker_url?: string; token?: string; kind: string; model_id: string; params: Record<string, unknown> }) =>
    postJson<{ job_id?: string; outputs?: Record<string, unknown>; error?: string }>("/api/worker/proxy", req),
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
