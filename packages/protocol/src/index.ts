import { z } from "zod"

// ── 3-Tier Compute Architecture ──

export const ComputeTierSchema = z.enum(["local", "cloud-api", "cloud-gpu"])
export type ComputeTier = z.infer<typeof ComputeTierSchema>

export const ModelCategorySchema = z.enum([
  "asr",
  "translation",
  "tts",
  "separation",
  "lipsync",
  "ocr",
])
export type ModelCategory = z.infer<typeof ModelCategorySchema>

export const LicenseRiskSchema = z.enum(["commercial-safe", "non-commercial", "check-terms"])
export type LicenseRisk = z.infer<typeof LicenseRiskSchema>

export const StageRoutingSchema = z.object({
  asr: z.object({ tier: ComputeTierSchema, providerId: z.string(), modelId: z.string() }),
  translation: z.object({ tier: ComputeTierSchema, providerId: z.string(), modelId: z.string() }),
  tts: z.object({ tier: ComputeTierSchema, providerId: z.string(), modelId: z.string() }),
  separation: z.object({ tier: ComputeTierSchema, providerId: z.string(), modelId: z.string() }),
  lipsync: z.object({ tier: ComputeTierSchema, providerId: z.string(), modelId: z.string() }),
  ocr: z.object({ tier: ComputeTierSchema, providerId: z.string(), modelId: z.string() }),
})
export type StageRouting = z.infer<typeof StageRoutingSchema>

// ── Subtitle Layout & Live Streaming ──

export const SubtitleLayoutModeSchema = z.enum(["wrap", "ellipsis", "shrink", "rollup"])
export const SubtitleGrowSchema = z.enum(["up", "center", "down"])

export const SubtitleEventSchema = z.object({
  type: z.enum(["upsert", "clear", "style"]),
  id: z.number().optional(),
  speaker: z.enum(["them", "you", "unknown"]).optional(),
  original: z.string().optional(),
  translation: z.string().optional(),
  translations: z.record(z.string()).optional(),
  lang: z.string().optional(),
  partial: z.boolean().optional(),
  ts: z.number().optional(),
})
export type SubtitleEvent = z.infer<typeof SubtitleEventSchema>

// ── App-Aware Output Rules (Hex-inspired) ──

export const AppAwareRuleSchema = z.object({
  id: z.string(),
  appMatch: z.string(),
  workspace: z.enum(["live", "dictate", "meetings", "ocr"]),
  targetLang: z.string().default("fa"),
  promptPreset: z.enum(["daily", "esports", "anime", "technical", "meeting", "custom"]).default("daily"),
  translateOnPaste: z.boolean().default(false),
  glossaryId: z.string().optional(),
})
export type AppAwareRule = z.infer<typeof AppAwareRuleSchema>

// ── Video Dubbing & Lip-Sync Studio (dubbing-lipsync-findings.md) ──

export const DubTimingModeSchema = z.enum(["lip-sync-audio", "smart-fit", "concise"])
export const TranslationPassModeSchema = z.enum(["fast", "autofit", "cinematic-3pass"])
export const LipSyncEngineSchema = z.enum(["none", "facefusion-edtalk-256", "musetalk-1.5-realtime", "latentsync-1.6-512"])
export type LipSyncEngine = z.infer<typeof LipSyncEngineSchema>

export const CastSpeakerSchema = z.object({
  speakerId: z.string(),
  displayName: z.string(),
  cloneMode: z.enum(["per-line", "fixed-reference", "designed-voice", "preset-voice"]).default("per-line"),
  referenceClipPath: z.string().optional(),
  referenceText: z.string().optional(),
  ttsModelId: z.string().default("omnivoice-gguf"),
  voiceDesignPrompt: z.string().optional(),
  speedBias: z.number().min(0.6).max(1.5).default(1.0),
})
export type CastSpeaker = z.infer<typeof CastSpeakerSchema>

export const DubCueTakeSchema = z.object({
  takeId: z.string(),
  audioPath: z.string(),
  durationSec: z.number(),
  speedRatio: z.number(),
  engineId: z.string(),
  createdAt: z.number(),
  selected: z.boolean(),
})
export type DubCueTake = z.infer<typeof DubCueTakeSchema>

export const DubCueSchema = z.object({
  index: z.number(),
  startSec: z.number(),
  endSec: z.number(),
  speakerId: z.string(),
  originalText: z.string(),
  translatedText: z.string(),
  timingMode: DubTimingModeSchema.default("smart-fit"),
  speedRatio: z.number().default(1.0),
  speedWarning: z.boolean().default(false), // true when > 1.5x
  takes: z.array(DubCueTakeSchema).default([]),
  dirty: z.boolean().default(false),
})
export type DubCue = z.infer<typeof DubCueSchema>

export const LipSyncConfigSchema = z.object({
  engine: LipSyncEngineSchema.default("none"),
  tier: ComputeTierSchema.default("local"),
  targetFps: z.number().int().default(25), // MuseTalk trained at 25fps
  bboxShift: z.number().int().min(-30).max(30).default(0),
  edtalkWeight: z.number().min(0).max(1).default(0.85),
  shotByShotRouting: z.boolean().default(true),
  skipNonFrontalShots: z.boolean().default(true),
  faceRestore: z.enum(["none", "codeformer-light", "gfpgan-light"]).default("none"),
  remuxBackgroundAmbience: z.boolean().default(true),
})
export type LipSyncConfig = z.infer<typeof LipSyncConfigSchema>

export const DubProjectSchema = z.object({
  projectId: z.string(),
  title: z.string(),
  sourcePath: z.string(),
  sourceUrl: z.string().optional(),
  sourceLang: z.string().default("auto"),
  targetLang: z.string().default("en"),
  keepMusicAndAmbience: z.boolean().default(true),
  translationPassMode: TranslationPassModeSchema.default("cinematic-3pass"),
  maxSpeedRatio: z.number().min(1.0).max(2.0).default(1.5),
  preview60sOnly: z.boolean().default(false),
  cast: z.array(CastSpeakerSchema).default([]),
  cues: z.array(DubCueSchema).default([]),
  lipsync: LipSyncConfigSchema.default({}),
  stage: z.enum(["import", "separate", "transcribe", "translate", "synthesize", "lipsync", "exported"]).default("import"),
  cleanVocalStemPath: z.string().optional(),
  ambienceStemPath: z.string().optional(),
  outputVideoPath: z.string().optional(),
})
export type DubProject = z.infer<typeof DubProjectSchema>

// ── Tier 3 Cloud GPU Session ──

export const CloudGpuBackendSchema = z.enum(["colab-bridge", "modal", "runpod", "byo-node"])
export type CloudGpuBackend = z.infer<typeof CloudGpuBackendSchema>

export const CloudGpuStatusSchema = z.object({
  connected: z.boolean(),
  backend: CloudGpuBackendSchema.optional(),
  gpuName: z.string().optional(),
  vramTotalMb: z.number().optional(),
  vramFreeMb: z.number().optional(),
  endpointUrl: z.string().optional(),
  idleShutdownMinutes: z.number().default(10),
  budgetCapUsd: z.number().default(5.0),
  spentUsd: z.number().default(0),
  latencyMs: z.number().optional(),
  state: z.enum(["disconnected", "authenticating", "booting", "ready", "busy", "error"]).default("disconnected"),
  message: z.string().optional(),
})
export type CloudGpuStatus = z.infer<typeof CloudGpuStatusSchema>
