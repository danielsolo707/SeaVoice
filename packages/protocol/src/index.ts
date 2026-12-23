import { z } from "zod"

export * from "./layout.js"
export * from "./ttsQueue.js"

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
export const MAX_SUBTITLE_TRANSLATIONS = 32

const CONTROL_CHARS_RE = /[\u0000-\u0008\u000b\u000c\u000e-\u001f\u007f]/
const FORBIDDEN_MAP_KEYS = new Set(["__proto__", "constructor", "prototype"])

const SafeSubtitleTextSchema = z
  .string()
  .max(MAX_SUBTITLE_TEXT_CHARS)
  .refine((v) => !CONTROL_CHARS_RE.test(v), "control characters are not allowed in subtitle text")

const SafeTranslationsSchema = z
  .any()
  .superRefine((val, ctx) => {
    if (typeof val !== "object" || val === null || Array.isArray(val)) {
      ctx.addIssue({ code: z.ZodIssueCode.custom, message: "translations must be an object" })
      return
    }
    const keys = Object.getOwnPropertyNames(val)
    if (keys.length > MAX_SUBTITLE_TRANSLATIONS) {
      ctx.addIssue({
        code: z.ZodIssueCode.custom,
        message: `translations map must have at most ${MAX_SUBTITLE_TRANSLATIONS} keys`,
      })
      return
    }
    for (const k of keys) {
      if (FORBIDDEN_MAP_KEYS.has(k)) {
        ctx.addIssue({ code: z.ZodIssueCode.custom, message: `forbidden translations key: ${k}` })
        return
      }
      const parsed = SafeSubtitleTextSchema.safeParse((val as Record<string, unknown>)[k])
      if (!parsed.success) {
        ctx.addIssue({ code: z.ZodIssueCode.custom, message: `invalid translation value for key ${k}` })
        return
      }
    }
  })
  .transform((val) => val as Record<string, string>)

export const SubtitleEventSchema = z.object({
  type: z.enum(["upsert", "clear", "style"]),
  id: z.number().int().nonnegative().max(Number.MAX_SAFE_INTEGER).optional(),
  speaker: z.enum(["them", "you", "unknown"]).optional(),
  original: SafeSubtitleTextSchema.optional(),
  translation: SafeSubtitleTextSchema.optional(),
  translations: SafeTranslationsSchema.optional(),
  lang: z.string().min(1).max(35).optional(),
  partial: z.boolean().optional(),
  ts: z.number().finite().nonnegative().optional(),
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
