export interface SpeakerPaletteSlot {
  accentVar: string
  slot: "mint" | "blue" | "amber" | "coral" | "teal" | "magenta" | "green" | "gray"
}

export const SPEAKER_PALETTE: readonly SpeakerPaletteSlot[] = [
  { accentVar: "var(--sg-mint-a, var(--sg-teal-a))", slot: "mint" },
  { accentVar: "var(--sg-blue-a)", slot: "blue" },
  { accentVar: "var(--sg-amber-a)", slot: "amber" },
  { accentVar: "var(--sg-coral-a)", slot: "coral" },
  { accentVar: "var(--sg-teal-a, var(--sg-blue-a))", slot: "teal" },
  { accentVar: "var(--sg-magenta-a, var(--sg-coral-a))", slot: "magenta" },
  { accentVar: "var(--sg-green-a, var(--sg-mint-a))", slot: "green" },
  { accentVar: "var(--sg-gray-a, var(--sg-blue-a))", slot: "gray" },
]

export function parseSpeakerId(speaker?: string | null): number | null {
  if (!speaker) return null
  const m = /^spk:(\d+)$/i.exec(speaker.trim())
  if (!m) return null
  const n = Number(m[1])
  return Number.isFinite(n) && n > 0 ? n : null
}

export function speakerColorSlot(speakerId: number | null, colorIdx?: number | null): SpeakerPaletteSlot {
  if (colorIdx != null && Number.isFinite(colorIdx)) {
    const i = ((Math.floor(colorIdx) % SPEAKER_PALETTE.length) + SPEAKER_PALETTE.length) % SPEAKER_PALETTE.length
    return SPEAKER_PALETTE[i]!
  }
  if (speakerId != null && speakerId > 0) {
    return SPEAKER_PALETTE[(speakerId - 1) % SPEAKER_PALETTE.length]!
  }
  return SPEAKER_PALETTE[7]!
}

export function formatSpeakerLabel(speaker?: string | null, t?: (k: string) => string): string {
  if (speaker === "you") return t ? t("spk_you") : "You"
  const id = parseSpeakerId(speaker)
  if (id != null) return `${t ? t("spk_prefix") : "Speaker"} ${id}`
  return ""
}
