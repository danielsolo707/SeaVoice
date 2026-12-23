/**
 * Typed live client for SeaVoice Engine Daemon (http://127.0.0.1:8787) + Tauri v2 IPC.
 * Gracefully degrades when running standalone UI preview without daemon running.
 */

export const DAEMON_BASE = "http://127.0.0.1:8787"

export interface HardwareInfo {
  gpu_name: string
  vram_total_mb: number
  vram_free_mb: number
  has_cuda: boolean
  has_vulkan: boolean
  recommended_quant: string
  lan_ip: string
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
  speaking: boolean
  buffer_sec: number
  max_speech_sec: number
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
  gpu_name: string
  vram_total_mb: number
  vram_free_mb: number
  backend: string
  asr_backends?: string[]
  loaded_models?: string[]
  ffmpeg?: boolean
  ffprobe?: boolean
}

export interface WorkerStatus {
  ok: boolean
  local_running: boolean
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
  activeApp: () => getJson<ActiveWindowInfo>("/api/active-app"),
  qr: () => getJson<{ url: string; svg: string }>("/api/qr"),
  liveStatus: () =>
    getJson<{ running: boolean; loopback_active: boolean; mic_active: boolean; session_id?: number }>("/api/live/status"),
  liveStart: (opts: {
    loopback_device?: string
    mic_device?: string
    include_mic?: boolean
    vad_mode?: string
    mode?: string
  }) => postJson<{ running: boolean; warnings?: string[]; session_id?: number }>("/api/live/start", opts),
  liveStop: () => postJson<{ running: boolean }>("/api/live/stop", {}),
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
  overlayPrefsGet: () =>
    getJson<{ layout_mode: string; font_size: number; opacity: number; theme: string; mode: string }>(
      "/api/overlay/prefs",
    ),
  overlayPrefsSet: (prefs: {
    layout_mode: string
    font_size: number
    opacity: number
    theme: string
    mode: string
  }) => postJson<{ ok: boolean }>("/api/overlay/prefs", prefs),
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
  window.open("/overlay.html", "seavoice-overlay", "width=560,height=240")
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
