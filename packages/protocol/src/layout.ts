// Subtitle cue timing & wrapping rules, shared by the overlay and the live feed.
//
// Why this exists (32-minute Chinese stress test, 2026-12-23):
// - A long silence stretched one cue to 46s on screen ("stuck subtitle").
// - 106/317 segments were >7s and 32 were >42 chars; the longest was 107
//   chars, turning the overlay into a wall of text.
// - The file tail produced no cue at all.
// The daemon caps speech segments, but display lifetime is a client concern:
// a cue that stops receiving updates must close itself.

/** Hard cap: no cue stays on the overlay longer than this after its last update. */
export const MAX_CUE_DISPLAY_MS = 7_000
/** A partial cue with no update for this long is treated as closed by silence. */
export const SILENCE_CLOSE_MS = 2_500
/** Readable line width for overlay/feed text (chars, CJK counts the same). */
export const MAX_CUE_LINE_CHARS = 42
/** Overlay never renders more lines than this per text block. */
export const MAX_CUE_LINES = 3

const MIN_DISPLAY_MS = 3_000
const MS_PER_CHAR = 90

/**
 * How long a finished cue stays readable: scales with text length so short
 * cues clear quickly and long cues get reading time, never above the cap.
 */
export function cueDisplayMs(text: string): number {
  const chars = [...text.trim()].length
  return Math.min(MAX_CUE_DISPLAY_MS, Math.max(MIN_DISPLAY_MS, 2_000 + chars * MS_PER_CHAR))
}

export interface TimedCue {
  partial?: boolean
  /** Client-side epoch ms of the last upsert for this cue. */
  updated_at: number
  original?: string
  translation?: string
}

/**
 * Close a partial cue that silence left open, and drop finished cues whose
 * display window has passed. Pure: callers pass `now` and render the result.
 * Feed callers usually keep history, so they use `closeStalePartials` instead.
 */
export function pruneExpiredCues<T extends TimedCue>(cues: readonly T[], now: number): T[] {
  const out: T[] = []
  for (const cue of cues) {
    const idle = now - cue.updated_at
    if (cue.partial) {
      if (idle < SILENCE_CLOSE_MS) {
        out.push(cue)
      } else if (idle < SILENCE_CLOSE_MS + cueDisplayMs(cue.translation || cue.original || "")) {
        // Silence closed it: show the final form for its reading window.
        out.push({ ...cue, partial: false })
      }
      continue
    }
    if (idle < cueDisplayMs(cue.translation || cue.original || "")) out.push(cue)
  }
  return out
}

/** Feed variant: finalize stale partials in place, never remove history. */
export function closeStalePartials<T extends TimedCue>(cues: readonly T[], now: number): T[] {
  let changed = false
  const out = cues.map((cue) => {
    if (cue.partial && now - cue.updated_at >= SILENCE_CLOSE_MS) {
      changed = true
      return { ...cue, partial: false }
    }
    return cue
  })
  return changed ? out : (cues as T[])
}

const CLAUSE_BREAKS = new Set([..."。！？!?…；;：:，,、·—"])
const SENTENCE_ENDS = new Set([..."。！？!?…"])

/**
 * Split cue text into readable lines of at most `maxChars` chars.
 * Prefers clause/sentence boundaries, then spaces; spaceless scripts (CJK)
 * are hard-split. Balanced: a 107-char cue becomes 3 lines of ~36, not
 * 42+42+23. Returns at most `maxLines` lines unless the text cannot fit,
 * in which case the last line carries the remainder (feed shows everything;
 * overlay additionally caps with CSS).
 */
export function wrapCueText(
  text: string,
  maxChars: number = MAX_CUE_LINE_CHARS,
  maxLines: number = MAX_CUE_LINES,
): string[] {
  const clean = text.replace(/\s+/g, " ").trim()
  if (!clean) return []
  const chars = [...clean]
  if (chars.length <= maxChars) return [clean]

  const lineCount = Math.min(maxLines, Math.ceil(chars.length / maxChars))
  const target = Math.ceil(chars.length / lineCount)
  const lines: string[] = []
  let rest = clean

  while (lines.length < lineCount - 1) {
    const restChars = [...rest]
    if (restChars.length <= maxChars) break
    const cut = pickCut(rest, Math.min(target, maxChars), maxChars)
    lines.push(rest.slice(0, cut).trim())
    rest = rest.slice(cut).trim()
  }
  if (rest) lines.push(rest)
  return lines.filter(Boolean)
}

/** Choose a cut index (in UTF-16 units) near `target`, never beyond `maxChars` chars. */
function pickCut(text: string, target: number, maxChars: number): number {
  const chars = [...text]
  const limit = Math.min(maxChars, chars.length - 1)
  let best = -1
  let bestScore = -Infinity
  for (let i = Math.max(8, Math.floor(target * 0.55)); i <= limit; i++) {
    const ch = chars[i - 1]
    const next = chars[i]
    let score = -Math.abs(i - target)
    if (SENTENCE_ENDS.has(ch)) score += 40
    else if (CLAUSE_BREAKS.has(ch)) score += 25
    else if (ch === " " || next === " ") score += 15
    else if (ch === "." && next === " ") score += 40
    if (score > bestScore) {
      bestScore = score
      best = i
    }
  }
  if (best < 0) best = limit
  // Convert char index back to a string slice index.
  return chars.slice(0, best).join("").length
}
