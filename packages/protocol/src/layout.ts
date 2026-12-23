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
const INVISIBLE_ONLY_RE = /^[\s\u200b-\u200f\u202a-\u202e\u2060-\u206f\ufeff]*$/
const CJK_RE = /[\u2e80-\u2fdf\u3040-\u30ff\u31f0-\u31ff\u3400-\u4dbf\u4e00-\u9fff\uac00-\ud7af\uf900-\ufaff]/

const graphemeSegmenter =
  typeof Intl !== "undefined" && "Segmenter" in Intl
    ? new Intl.Segmenter(undefined, { granularity: "grapheme" })
    : null

function splitGraphemes(text: string): string[] {
  if (!graphemeSegmenter) return [...text]
  return Array.from(graphemeSegmenter.segment(text), (s) => s.segment)
}

function isBreakChar(g: string): boolean {
  return g === " " || CLAUSE_BREAKS.has(g) || SENTENCE_ENDS.has(g) || CJK_RE.test(g)
}

/**
 * Split cue text into readable, grapheme-safe lines of at most `maxChars` code points.
 * - Drops whitespace/invisible-only cues (`ZWSP`/`ZWNJ`/`RLM`).
 * - Keeps ZWJ emoji sequences and Arabic/Persian combining marks intact.
 * - Never splits LTR words, URLs, or dates mid-token unless a single unbroken token
 *   alone exceeds `maxChars`.
 */
export function wrapCueText(
  text: string,
  maxChars: number = MAX_CUE_LINE_CHARS,
  maxLines: number = MAX_CUE_LINES,
): string[] {
  const clean = text.replace(/\s+/g, " ").trim()
  if (!clean || INVISIBLE_ONLY_RE.test(clean)) return []
  const cpLen = [...clean].length
  if (cpLen <= maxChars) return [clean]

  const lineCount = Math.min(maxLines, Math.ceil(cpLen / maxChars))
  const target = Math.ceil(cpLen / lineCount)
  const lines: string[] = []
  let rest = clean

  while (lines.length < lineCount - 1) {
    if ([...rest].length <= maxChars) break
    const restG = splitGraphemes(rest)
    const cut = pickCut(restG, Math.min(target, maxChars), maxChars)
    const head = restG.slice(0, cut).join("").trim()
    const tail = restG.slice(cut).join("").trim()
    if (!head) break
    lines.push(head)
    rest = tail
  }
  if (rest) {
    if ([...rest].length > maxChars && lines.length >= maxLines - 1) {
      const restG = splitGraphemes(rest)
      const hasSpaces = rest.includes(" ")
      if (hasSpaces && [...rest].length > maxChars * 2) {
        let cp = 0
        let cut = 0
        let lastBreak = 0
        for (let i = 0; i < restG.length; i++) {
          const nextCp = cp + [...restG[i]].length
          if (nextCp > maxChars - 1) break
          cp = nextCp
          cut = i + 1
          if (isBreakChar(restG[i])) lastBreak = cut
        }
        const finalCut = lastBreak > 8 ? lastBreak : Math.max(1, cut)
        lines.push(`${restG.slice(0, finalCut).join("").trim()}…`)
      } else {
        lines.push(rest)
      }
    } else {
      lines.push(rest)
    }
  }
  return lines.filter((l) => l && !INVISIBLE_ONLY_RE.test(l))
}

/** Choose a grapheme cut index near `target` (measured in code points), keeping tokens intact. */
function pickCut(graphemes: string[], target: number, maxChars: number): number {
  let cpSoFar = 0
  let best = -1
  let bestScore = -Infinity
  let maxSafeIdx = 1
  const minPos = Math.max(1, Math.floor(target * 0.45))

  for (let i = 1; i < graphemes.length; i++) {
    cpSoFar += [...graphemes[i - 1]].length
    if (cpSoFar > maxChars) break
    maxSafeIdx = i
    if (cpSoFar < minPos) continue
    const ch = graphemes[i - 1]
    const next = graphemes[i]
    let score = -Math.abs(cpSoFar - target)
    if (SENTENCE_ENDS.has(ch)) score += 60
    else if (CLAUSE_BREAKS.has(ch)) score += 40
    else if (ch === " " || next === " ") score += 50
    else if (CJK_RE.test(ch) || CJK_RE.test(next)) score += 10
    else continue // Do NOT break inside Latin/Persian/number/URL tokens!
    if (score > bestScore) {
      bestScore = score
      best = i
    }
  }
  return best >= 0 ? best : maxSafeIdx
}
