import type { CatalogModelItem } from "../../lib/daemon.js"

export function formatContext(tokens: number): string {
  if (!tokens || tokens <= 0) return ""
  if (tokens >= 1_000_000) return `${(tokens / 1_000_000).toFixed(tokens % 1_000_000 === 0 ? 0 : 1)}M`
  if (tokens >= 1_000) return `${Math.round(tokens / 1_000)}K`
  return String(tokens)
}

export function isModelExplicitlyFree(m: CatalogModelItem): boolean {
  if (m.model_type !== "chat" && m.model_type !== "transcription") return false
  if (m.cost.has_explicit_cost === false) return false
  if (m.cost.has_other_modality_cost) return false
  if (m.model_type === "transcription" && m.cost.audio_input != null) {
    return m.cost.audio_input <= 0
  }
  return (m.cost.input ?? 0) <= 0 && (m.cost.output ?? 0) <= 0 && (m.cost.audio_input ?? 0) <= 0
}

export function formatCostPair(m: CatalogModelItem): string {
  if (m.cost.has_explicit_cost === false || m.cost.has_other_modality_cost) {
    return "—"
  }
  if (m.model_type === "transcription" && m.cost.audio_input != null) {
    if (m.cost.audio_input <= 0) return "Free"
    const unit = m.cost.audio_input_unit === "minute" ? "/min" : "/1M tok"
    return `$${m.cost.audio_input < 0.01 ? m.cost.audio_input.toFixed(4) : m.cost.audio_input.toFixed(2)}${unit}`
  }
  const inp = m.cost.input ?? 0
  const out = m.cost.output ?? 0
  if (inp <= 0 && out <= 0) {
    return m.model_type === "chat" || m.model_type === "transcription" ? "Free" : "—"
  }
  const fmt = (n: number) => (n < 0.1 ? n.toFixed(3) : n < 10 ? n.toFixed(2) : n.toFixed(1))
  return `$${fmt(inp)} / $${fmt(out)}`
}

export function formatUsd(usd: number): string {
  if (!Number.isFinite(usd) || usd <= 0) return "$0.00"
  if (usd < 0.001) return `<$0.001`
  if (usd < 0.1) return `$${usd.toFixed(4)}`
  return `$${usd.toFixed(2)}`
}

export function formatRelativeAge(epochSec: number | null | undefined): string {
  if (!epochSec) return ""
  const diff = Math.max(0, Math.floor(Date.now() / 1000) - epochSec)
  if (diff < 60) return `${diff}s ago`
  if (diff < 3600) return `${Math.floor(diff / 60)}m ago`
  if (diff < 86400) return `${Math.floor(diff / 3600)}h ago`
  return `${Math.floor(diff / 86400)}d ago`
}

export function splitHighlight(label: string, query: string): { before: string; match: string; after: string } | null {
  const q = query.trim().split(/\s+/)[0]
  if (!q) return null
  const idx = label.toLowerCase().indexOf(q.toLowerCase())
  if (idx < 0) return null
  return {
    before: label.slice(0, idx),
    match: label.slice(idx, idx + q.length),
    after: label.slice(idx + q.length),
  }
}

export function parseModelRef(ref: string): { provider_id: string; model_id: string; variant?: string } | null {
  const trimmed = ref.trim()
  const [path, variant] = trimmed.split("#")
  const slash = path.indexOf("/")
  if (slash <= 0 || slash === path.length - 1) return null
  return {
    provider_id: path.slice(0, slash),
    model_id: path.slice(slash + 1),
    variant: variant?.trim() || undefined,
  }
}

export function formatRouteLabel(
  providerId: string | null | undefined,
  model: string | null | undefined,
  variant?: string | null,
): string {
  const pid = (providerId ?? "").trim()
  const mid = (model ?? "").trim()
  const base = !pid
    ? mid
    : !mid
      ? pid
      : mid.startsWith(`${pid}/`)
        ? mid
        : `${pid}/${mid}`
  const v = (variant ?? "").trim()
  return v ? `${base}#${v}` : base
}

export function modalityLabel(type: string): string {
  switch (type) {
    case "chat":
      return "MT / Chat"
    case "transcription":
      return "ASR"
    case "speech":
      return "TTS"
    case "realtime":
      return "Realtime"
    case "embedding":
      return "Embed"
    case "image":
      return "Image"
    case "video":
      return "Video"
    case "decision":
      return "Decision"
    default:
      return type
  }
}
