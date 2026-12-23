import { z } from "zod"

export * from "./layout.js"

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

/** A live subtitle line is short; anything longer is a bug or an attack on the overlay renderer. */
export const MAX_SUBTITLE_TEXT_CHARS = 2000

export const SubtitleEventSchema = z.object({
  type: z.enum(["upsert", "clear", "style"]),
  id: z.number().int().nonnegative().optional(),
  speaker: z.enum(["them", "you", "unknown"]).optional(),
  original: z.string().max(MAX_SUBTITLE_TEXT_CHARS).optional(),
  translation: z.string().max(MAX_SUBTITLE_TEXT_CHARS).optional(),
  translations: z.record(z.string().max(MAX_SUBTITLE_TEXT_CHARS)).optional(),
  lang: z.string().max(35).optional(),
  partial: z.boolean().optional(),
  ts: z.number().nonnegative().optional(),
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
