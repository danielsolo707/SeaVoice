import type { LicenseRisk, ModelCategory } from "@seavoice/protocol"

export interface LocalModelSpec {
  readonly id: string
  readonly name: string
  readonly category: ModelCategory
  readonly runtime: "transcribe-cpp" | "llama-server" | "omnivoice-gguf" | "audio-cpp" | "uv-gpu-worker" | "windows-ocr"
  readonly quant?: string
  readonly sizeGb: number
  readonly minVramGb: number
  readonly recommendedVramGb: number
  readonly supportsVulkan: boolean
  readonly supportsCpu: boolean
  readonly supportsPersian: boolean
  readonly license: string
  readonly licenseRisk: LicenseRisk
  readonly languages: string
  readonly summary: string
  readonly sources: readonly string[]
  readonly sha256?: string
  readonly cloudGpuRecommended?: boolean
}

/**
 * Curated 6-category Local Model Hub catalog (combining Hex, VoiceStudio, VideoLingo,
 * MuseTalk, LatentSync, Qwen3, and LiveTranslate findings).
 */
export const LOCAL_MODEL_CATALOG: readonly LocalModelSpec[] = [
  // ── 1. ASR (Speech-to-Text) ──
  {
    id: "parakeet-v3-gguf",
    name: "NVIDIA Parakeet v3 (Streaming)",
    category: "asr",
    runtime: "transcribe-cpp",
    quant: "Q8_0",
    sizeGb: 0.65,
    minVramGb: 1.5,
    recommendedVramGb: 2,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: false,
    license: "CC-BY-4.0",
    licenseRisk: "commercial-safe",
    languages: "25 European langs (instant live streaming)",
    summary: "Writes while you speak with <200ms latency via native Vulkan/CPU transcribe-cpp.",
    sources: ["https://huggingface.co/nvidia/parakeet-tdt-0.6b-v3"],
  },
  {
    id: "whisper-large-v3-turbo",
    name: "Whisper large-v3-turbo",
    category: "asr",
    runtime: "transcribe-cpp",
    quant: "Q8_0 / int8",
    sizeGb: 1.62,
    minVramGb: 2.5,
    recommendedVramGb: 4,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: true,
    license: "MIT",
    licenseRisk: "commercial-safe",
    languages: "99+ languages (Persian, English, Japanese, Chinese...)",
    summary: "Universal multilingual ASR with vocabulary injection support.",
    sources: ["https://huggingface.co/Systran/faster-whisper-large-v3-turbo"],
  },
  {
    id: "qwen3-asr-0.6b",
    name: "Qwen3-ASR 0.6B (+ ForcedAligner)",
    category: "asr",
    runtime: "transcribe-cpp",
    quant: "Q8_0",
    sizeGb: 1.2,
    minVramGb: 2,
    recommendedVramGb: 4,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: true,
    license: "Apache-2.0",
    licenseRisk: "commercial-safe",
    languages: "52 langs & dialects incl. Persian, Singing & BGM robust",
    summary: "Unified streaming/offline ASR resilient to background music; pairs with Qwen3-ForcedAligner.",
    sources: ["https://huggingface.co/Qwen/Qwen3-ASR-0.6B"],
  },
  {
    id: "qwen3-asr-1.7b",
    name: "Qwen3-ASR 1.7B (Studio Accuracy)",
    category: "asr",
    runtime: "uv-gpu-worker",
    quant: "BF16",
    sizeGb: 3.5,
    minVramGb: 5,
    recommendedVramGb: 8,
    supportsVulkan: false,
    supportsCpu: false,
    supportsPersian: true,
    license: "Apache-2.0",
    licenseRisk: "commercial-safe",
    languages: "52 langs & dialects incl. Persian",
    summary: "Flagship open-source ASR accuracy for dubbing and meetings.",
    sources: ["https://huggingface.co/Qwen/Qwen3-ASR-1.7B"],
  },
  // ── 2. Translation / LLM ──
  {
    id: "hy-mt3-1.8b",
    name: "Hy-MT3 1.8B (Fast Local MT)",
    category: "translation",
    runtime: "llama-server",
    quant: "Q4_K_M",
    sizeGb: 1.26,
    minVramGb: 2,
    recommendedVramGb: 4,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: true,
    license: "Apache-2.0",
    licenseRisk: "commercial-safe",
    languages: "Multilingual neural MT",
    summary: "Dedicated compact offline translator via llama.cpp Vulkan/CPU.",
    sources: [
      "https://huggingface.co/tencent/Hy-MT3-1.8B-GGUF/resolve/main/Hy-MT3-1.8B-Q4_K_M.gguf",
      "https://hf-mirror.com/tencent/Hy-MT3-1.8B-GGUF/resolve/main/Hy-MT3-1.8B-Q4_K_M.gguf",
    ],
    sha256: "bae6e591103654ff43ef0de7d1492f6e6df1f955505f6bb2cc52e86fc399a942",
  },
  {
    id: "hy-mt3-7b",
    name: "Hy-MT3 7B (High-Quality Local MT)",
    category: "translation",
    runtime: "llama-server",
    quant: "Q4_K_M",
    sizeGb: 4.79,
    minVramGb: 6,
    recommendedVramGb: 8,
    supportsVulkan: true,
    supportsCpu: false,
    supportsPersian: true,
    license: "Apache-2.0",
    licenseRisk: "commercial-safe",
    languages: "Multilingual neural MT",
    summary: "Rich offline dubbing/subtitle translator fitting cleanly in 8GB VRAM.",
    sources: [
      "https://huggingface.co/tencent/Hy-MT3-7B-GGUF/resolve/main/Hy-MT3-7B-Q4_K_M.gguf",
    ],
    sha256: "e08a5098918c6615e1a84fbe714637237bfdc832e17761bdde4bb65878eb17c9",
  },
  {
    id: "galtransl-v4-4b",
    name: "GalTransl v4 4B (Anime / VN / Games)",
    category: "translation",
    runtime: "llama-server",
    quant: "Q5_K_S",
    sizeGb: 2.63,
    minVramGb: 4,
    recommendedVramGb: 6,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: false,
    license: "Apache-2.0",
    licenseRisk: "commercial-safe",
    languages: "Japanese -> Chinese / English",
    summary: "Specialized visual-novel & anime dialogue translator.",
    sources: [
      "https://huggingface.co/SakuraLLM/GalTransl-v4-4B-2601/resolve/main/Galtransl-v4-4B-2601-Q5_K_S.gguf",
    ],
    sha256: "2458cd336abc86d91f37df1a4375d59b96d32012fe6382c8265e640e84cea204",
  },
  // ── 3. TTS & Voice Cloning ──
  {
    id: "omnivoice-gguf",
    name: "OmniVoice GGUF (600+ langs, Zero-Shot Clone)",
    category: "tts",
    runtime: "omnivoice-gguf",
    quant: "Q8_0 (~945MB) / Q4_K_M (~659MB)",
    sizeGb: 0.95,
    minVramGb: 1,
    recommendedVramGb: 4,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: true,
    license: "CC-BY-NC-4.0 (Weights)",
    licenseRisk: "non-commercial",
    languages: "600+ languages incl. Persian, English, Japanese (40x realtime)",
    summary: "Per-line voice cloning & voice design with native Vulkan GGUF runtime. Non-commercial weights.",
    sources: ["https://huggingface.co/Serveurperso/OmniVoice-GGUF"],
  },
  {
    id: "cosyvoice-3",
    name: "CosyVoice 3 (Commercial-Safe Voice Clone)",
    category: "tts",
    runtime: "uv-gpu-worker",
    quant: "FP16",
    sizeGb: 3.1,
    minVramGb: 4,
    recommendedVramGb: 8,
    supportsVulkan: false,
    supportsCpu: false,
    supportsPersian: false,
    license: "Apache-2.0",
    licenseRisk: "commercial-safe",
    languages: "EN, ZH, JA, KO, DE, ES, FR, IT, RU (expressive streaming)",
    summary: "Commercial-safe Apache-2.0 zero-shot voice cloning for monetized dubbing.",
    sources: ["https://huggingface.co/FunAudioLLM/CosyVoice2-0.5B"],
  },
  {
    id: "qwen3-tts",
    name: "Qwen3-TTS (Expressive Streaming + Voice Design)",
    category: "tts",
    runtime: "uv-gpu-worker",
    quant: "BF16",
    sizeGb: 3.4,
    minVramGb: 4,
    recommendedVramGb: 8,
    supportsVulkan: false,
    supportsCpu: false,
    supportsPersian: false,
    license: "Apache-2.0",
    licenseRisk: "commercial-safe",
    languages: "Multilingual expressive streaming & cloning",
    summary: "Commercial-safe streaming TTS with natural emotion and voice design.",
    sources: ["https://huggingface.co/Qwen/Qwen3-TTS"],
  },
  // ── 4. Audio Separation & Speaker Diarization ──
  {
    id: "htdemucs",
    name: "HTDemucs (Keep Music & Ambience)",
    category: "separation",
    runtime: "uv-gpu-worker",
    quant: "FP16",
    sizeGb: 0.32,
    minVramGb: 2,
    recommendedVramGb: 4,
    supportsVulkan: false,
    supportsCpu: true,
    supportsPersian: true,
    license: "MIT",
    licenseRisk: "commercial-safe",
    languages: "Language-agnostic audio stem separation",
    summary: "Separates vocals cleanly from background music & ambience for dubbing and lip-sync.",
    sources: ["https://dl.fbaipublicfiles.com/demucs/hybrid_transformer/955717e8-8726e21a.th"],
  },
  {
    id: "sortformer-diar-4spk",
    name: "Sortformer 4-Speaker Diarization (GGUF)",
    category: "separation",
    runtime: "audio-cpp",
    quant: "Q8_0",
    sizeGb: 0.45,
    minVramGb: 1,
    recommendedVramGb: 2,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: true,
    license: "NVIDIA Open Model",
    licenseRisk: "check-terms",
    languages: "Language-agnostic multi-speaker diarization (up to 4 speakers)",
    summary: "Fast native diarization for Dubbing Cast Panel and Meeting speaker labels.",
    sources: ["https://huggingface.co/audio-cpp/audio.cpp-gguf"],
  },
  // ── 5. Visual Lip-Sync & Face Restoration ──
  {
    id: "facefusion-edtalk-256",
    name: "FaceFusion EDTalk 256 (Fast Lip-Sync Preview)",
    category: "lipsync",
    runtime: "uv-gpu-worker",
    quant: "ONNX FP16",
    sizeGb: 0.8,
    minVramGb: 4,
    recommendedVramGb: 6,
    supportsVulkan: false,
    supportsCpu: false,
    supportsPersian: true,
    license: "Check FaceFusion Terms",
    licenseRisk: "check-terms",
    languages: "Audio-driven visual lip-sync (256x256)",
    summary: "Fastest 30-second test to verify if lip-sync suits your footage before heavy renders.",
    sources: ["https://github.com/facefusion/facefusion"],
  },
  {
    id: "musetalk-1.5",
    name: "MuseTalk 1.5 Realtime (Local Production 25fps)",
    category: "lipsync",
    runtime: "uv-gpu-worker",
    quant: "FP16",
    sizeGb: 3.2,
    minVramGb: 4,
    recommendedVramGb: 8,
    supportsVulkan: false,
    supportsCpu: false,
    supportsPersian: true,
    license: "MIT",
    licenseRisk: "commercial-safe",
    languages: "Audio-driven visual lip-sync (256x256, 25fps)",
    summary: "Best local production lip-sync for 8GB VRAM GPUs; supports realtime mode & bbox_shift.",
    sources: ["https://huggingface.co/TMElyralab/MuseTalk"],
  },
  {
    id: "latentsync-1.6",
    name: "LatentSync 1.6 (512x512 Cinema Closeup — Cloud GPU)",
    category: "lipsync",
    runtime: "uv-gpu-worker",
    quant: "FP16",
    sizeGb: 5.4,
    minVramGb: 18,
    recommendedVramGb: 24,
    supportsVulkan: false,
    supportsCpu: false,
    supportsPersian: true,
    license: "Apache-2.0 / OpenRAIL++",
    licenseRisk: "commercial-safe",
    languages: "Audio-driven 512x512 diffusion lip-sync",
    summary: "Highest lip/teeth fidelity for hero closeups; auto-routed to Tier 3 Cloud GPU when local VRAM < 18GB.",
    sources: ["https://huggingface.co/ByteDance/LatentSync-1.6"],
    cloudGpuRecommended: true,
  },
  // ── 6. Screen OCR & Vision ──
  {
    id: "windows-native-ocr",
    name: "Windows Native OCR (Zero VRAM)",
    category: "ocr",
    runtime: "windows-ocr",
    sizeGb: 0,
    minVramGb: 0,
    recommendedVramGb: 0,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: true,
    license: "OS Built-in",
    licenseRisk: "commercial-safe",
    languages: "All installed Windows language packs (EN, JA, ZH, FA, RU...)",
    summary: "Sub-20ms built-in WinRT OCR with zero download and zero VRAM overhead.",
    sources: [],
  },
  {
    id: "rapidocr-onnx",
    name: "RapidOCR (ONNX Multi-Script Game/Manga)",
    category: "ocr",
    runtime: "uv-gpu-worker",
    quant: "ONNX",
    sizeGb: 0.12,
    minVramGb: 0,
    recommendedVramGb: 2,
    supportsVulkan: true,
    supportsCpu: true,
    supportsPersian: false,
    license: "Apache-2.0",
    licenseRisk: "commercial-safe",
    languages: "CJK, English, stylized game/manga fonts",
    summary: "High-accuracy ONNX OCR for stylized game fonts and busy backgrounds.",
    sources: ["https://github.com/RapidAI/RapidOCR"],
  },
] as const

export interface HardwareProfile {
  vramGb: number
  hasCuda: boolean
  hasVulkan: boolean
}

export function recommendModelsForHardware(
  hw: HardwareProfile,
): Record<ModelCategory, { model: LocalModelSpec; route: "local" | "cloud-gpu" }> {
  // A broken GPU probe (NaN/missing/negative VRAM) must fail safe to cloud,
  // never recommend heavy local models. NaN comparisons are always false.
  const vramGb = Number.isFinite(hw.vramGb) && hw.vramGb > 0 ? hw.vramGb : 0
  const pick = (cat: ModelCategory): { model: LocalModelSpec; route: "local" | "cloud-gpu" } => {
    const candidates = LOCAL_MODEL_CATALOG.filter((m) => m.category === cat)
    const fitting = candidates.filter((m) => {
      if (m.minVramGb > vramGb) return false
      if (!hw.hasCuda && !m.supportsVulkan && !m.supportsCpu) return false
      return true
    })
    const chosen = fitting[0] ?? candidates[0]
    const route = chosen.minVramGb > vramGb || chosen.cloudGpuRecommended ? "cloud-gpu" : "local"
    return { model: chosen, route }
  }
  return {
    asr: pick("asr"),
    translation: pick("translation"),
    tts: pick("tts"),
    separation: pick("separation"),
    lipsync: pick("lipsync"),
    ocr: pick("ocr"),
  }
}

export interface ModelsDevModel {
  id: string
  providerId: string
  name: string
  inputCostPerMillion?: number
  outputCostPerMillion?: number
  contextLimit?: number
  modalities: string[]
  reasoning: boolean
}

/** Fetch live models.dev catalog with resilient parsing (skips unknown entries like OpenCode). */
export async function fetchModelsDevCatalog(fetchImpl: typeof fetch = fetch): Promise<ModelsDevModel[]> {
  const resp = await fetchImpl("https://models.dev/api.json", {
    headers: { "User-Agent": "SeaVoice/0.1" },
  })
  if (!resp.ok) throw new Error(`models.dev HTTP ${resp.status}`)
  const raw = (await resp.json()) as Record<string, { models?: Record<string, Record<string, unknown>> }> | null
  const out: ModelsDevModel[] = []
  if (!raw || typeof raw !== "object") return out
  for (const [providerId, pData] of Object.entries(raw)) {
    const models = pData?.models
    if (!models || typeof models !== "object") continue
    for (const [modelId, m] of Object.entries(models)) {
      if (!m || typeof m !== "object") continue
      const cost = m.cost as { input?: number; output?: number } | undefined
      const limit = m.limit as { context?: number } | undefined
      const mod = m.modalities as { input?: string[]; output?: string[] } | undefined
      out.push({
        id: modelId,
        providerId,
        name: typeof m.name === "string" ? m.name : modelId,
        inputCostPerMillion: typeof cost?.input === "number" ? cost.input : undefined,
        outputCostPerMillion: typeof cost?.output === "number" ? cost.output : undefined,
        contextLimit: typeof limit?.context === "number" ? limit.context : undefined,
        modalities: [...(mod?.input ?? ["text"]), ...(mod?.output ?? ["text"])],
        reasoning: Boolean(m.reasoning),
      })
    }
  }
  return out
}
