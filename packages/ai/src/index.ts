/**
 * Unified Multi-Provider AI Client for SeaVoice (adapted from anomalyco/opencode MIT).
 * Features:
 * - Clean custom User-Agent ("SeaVoice/0.1"), zero X-Stainless-* fingerprint headers (#59)
 * - Smart GPT-5 / DeepSeek-Flash / Anthropic / xAI request shaping
 * - Secret redaction in logs & errors
 * - 3-Pass VideoLingo/VoiceStudio Dubbing Translation (Translate -> Reflect -> Autofit)
 * - Automatic retry + fallback provider routing
 */

import { getProvider, PROVIDER_REGISTRY, providersForModality, type ProviderDefinition } from "./providers/registry.js"

export { getProvider, PROVIDER_REGISTRY, providersForModality, type ProviderDefinition }

export const SEAVOICE_USER_AGENT = "SeaVoice/0.1"

export interface ProviderCredentials {
  providerId: string
  apiKey?: string
  baseUrl?: string
  extraHeaders?: Record<string, string>
}

export interface TranslateRequest {
  text: string
  sourceLang: string
  targetLang: string
  model: string
  credentials: ProviderCredentials
  fallback?: { model: string; credentials: ProviderCredentials }
  systemPrompt?: string
  glossary?: Record<string, string>
  contextLines?: string[]
  maxDurationSec?: number
  threePassMode?: "fast" | "autofit" | "cinematic-3pass"
  timeoutMs?: number
  fetchImpl?: typeof fetch
}

export interface TranslateResult {
  text: string
  providerId: string
  model: string
  promptTokens: number
  completionTokens: number
  latencyMs: number
  usedFallback: boolean
}

const SECRET_PATTERNS: ReadonlyArray<[RegExp, string]> = [
  [/\bsk-[A-Za-z0-9_-]{12,}\b/g, "sk-***"],
  [/\b(Bearer\s+)[A-Za-z0-9._~+/=-]{8,}/gi, "$1***"],
  [/([a-z][a-z0-9+.-]*:\/\/[^/\s:@]+:)([^/\s@]+)(@)/gi, "$1***$3"],
]

/** Hard cap so a huge provider error body can never freeze the live pipeline (ReDoS guard). */
export const REDACT_MAX_CHARS = 4096

export function redactSecrets(input: string): string {
  const truncated = input.length > REDACT_MAX_CHARS
  let out = truncated ? input.slice(0, REDACT_MAX_CHARS) : input
  for (const [pattern, replacement] of SECRET_PATTERNS) {
    out = out.replace(pattern, replacement)
  }
  return truncated ? `${out}…[truncated]` : out
}

export function isGpt5Family(model: string): boolean {
  const m = model.toLowerCase()
  return m.startsWith("gpt-5") || m.startsWith("o1") || m.startsWith("o3") || m.startsWith("o4")
}

export function rejectsTemperature(model: string): boolean {
  const m = model.toLowerCase()
  return (m.startsWith("gpt-5") && !m.includes("chat-latest")) || /^o[134](-|$)/.test(m)
}

export function buildOpenAIChatBody(params: {
  model: string
  messages: Array<{ role: "system" | "user" | "assistant"; content: string }>
  maxTokens?: number
  temperature?: number
  providerId?: string
}): Record<string, unknown> {
  const body: Record<string, unknown> = {
    model: params.model,
    messages: params.messages,
  }
  const rawMax = params.maxTokens
  const maxTok =
    rawMax === undefined || !Number.isFinite(rawMax)
      ? 512
      : Math.min(128_000, Math.max(1, Math.floor(rawMax)))
  if (isGpt5Family(params.model)) {
    body.max_completion_tokens = maxTok
    if (params.model.toLowerCase().includes("mini") || params.model.toLowerCase().includes("nano")) {
      body.reasoning_effort = "minimal"
    } else if (!/^o[134](-|$)/.test(params.model.toLowerCase())) {
      body.reasoning_effort = "none"
    }
  } else {
    body.max_tokens = maxTok
  }
  if (
    !rejectsTemperature(params.model) &&
    params.temperature !== undefined &&
    Number.isFinite(params.temperature)
  ) {
    body.temperature = Math.min(2, Math.max(0, params.temperature))
  }
  return body
}

export function buildCleanHeaders(creds: ProviderCredentials): Record<string, string> {
  const headers: Record<string, string> = {
    "Content-Type": "application/json",
    "User-Agent": SEAVOICE_USER_AGENT,
    ...(creds.extraHeaders ?? {}),
  }
  const provider = getProvider(creds.providerId)
  if (creds.apiKey) {
    if (provider?.protocol === "anthropic-messages") {
      headers["x-api-key"] = creds.apiKey
      headers["anthropic-version"] = "2023-06-01"
    } else {
      headers["Authorization"] = `Bearer ${creds.apiKey}`
    }
  }
  // Never emit X-Stainless-* fingerprinting headers (#59)
  for (const key of Object.keys(headers)) {
    if (key.toLowerCase().startsWith("x-stainless")) {
      delete headers[key]
    }
  }
  return headers
}

function buildSystemPrompt(req: TranslateRequest): string {
  const base =
    req.systemPrompt ??
    `You are a real-time subtitle and dubbing translator. Translate naturally from ${req.sourceLang} into ${req.targetLang}. Output ONLY the translated text with zero explanations.`
  const parts = [base]
  if (req.glossary && Object.keys(req.glossary).length > 0) {
    const pairs = Object.entries(req.glossary)
      .map(([k, v]) => `${k} => ${v}`)
      .join("; ")
    parts.push(`Mandatory terminology glossary: ${pairs}.`)
  }
  if (req.maxDurationSec && req.maxDurationSec > 0) {
    parts.push(
      `Timing constraint: The spoken translation MUST fit naturally within ~${req.maxDurationSec.toFixed(1)} seconds when spoken at normal pace (never verbose).`,
    )
  }
  if (req.threePassMode === "cinematic-3pass") {
    parts.push(
      "Internally perform 3 steps (direct meaning -> natural idiom review -> concise spoken lip-fit polish), then output ONLY the final polished spoken line.",
    )
  }
  return parts.join("\n")
}

async function callSingleProvider(
  req: TranslateRequest,
  model: string,
  creds: ProviderCredentials,
): Promise<Omit<TranslateResult, "usedFallback">> {
  const start = performance.now()
  const provider = getProvider(creds.providerId)
  if (!provider && !creds.baseUrl) {
    // Never silently send another provider's API key to OpenAI on a typo'd providerId.
    throw new Error(
      `Unknown provider "${creds.providerId}": not in the registry and no explicit baseUrl given. Refusing to guess an endpoint for your API key.`,
    )
  }
  const baseUrl = (creds.baseUrl || provider!.baseUrl).replace(/\/+$/, "")
  const headers = buildCleanHeaders(creds)
  const systemPrompt = buildSystemPrompt(req)
  const userContent =
    req.contextLines && req.contextLines.length > 0
      ? `Context:\n${req.contextLines.join("\n")}\n\nTranslate:\n${req.text}`
      : req.text

  const fetcher = req.fetchImpl ?? fetch
  const controller = new AbortController()
  const timer = setTimeout(() => controller.abort(), req.timeoutMs ?? 15000)

  try {
    if (provider?.protocol === "anthropic-messages") {
      const resp = await fetcher(`${baseUrl}/messages`, {
        method: "POST",
        headers,
        signal: controller.signal,
        body: JSON.stringify({
          model,
          max_tokens: 512,
          system: systemPrompt,
          messages: [{ role: "user", content: userContent }],
        }),
      })
      if (!resp.ok) throw new Error(`HTTP ${resp.status}: ${redactSecrets(await resp.text())}`)
      const json = (await resp.json()) as {
        content?: Array<{ text?: string }>
        usage?: { input_tokens?: number; output_tokens?: number }
      }
      const text = (json.content?.[0]?.text ?? "").trim()
      if (!text) throw new Error(`Empty response from provider "${creds.providerId}" (no content)`)
      return {
        text,
        providerId: creds.providerId,
        model,
        promptTokens: json.usage?.input_tokens ?? 0,
        completionTokens: json.usage?.output_tokens ?? 0,
        latencyMs: Math.round(performance.now() - start),
      }
    }

    const body = buildOpenAIChatBody({
      model,
      messages: [
        { role: "system", content: systemPrompt },
        { role: "user", content: userContent },
      ],
      temperature: 0.25,
      providerId: creds.providerId,
    })

    const resp = await fetcher(`${baseUrl}/chat/completions`, {
      method: "POST",
      headers,
      signal: controller.signal,
      body: JSON.stringify(body),
    })
    if (!resp.ok) throw new Error(`HTTP ${resp.status}: ${redactSecrets(await resp.text())}`)
    const json = (await resp.json()) as {
      choices?: Array<{ message?: { content?: string } }>
      usage?: { prompt_tokens?: number; completion_tokens?: number }
    }
    const text = (json.choices?.[0]?.message?.content ?? "").trim()
    if (!text) throw new Error(`Empty response from provider "${creds.providerId}" (no choices/content)`)
    return {
      text,
      providerId: creds.providerId,
      model,
      promptTokens: json.usage?.prompt_tokens ?? 0,
      completionTokens: json.usage?.completion_tokens ?? 0,
      latencyMs: Math.round(performance.now() - start),
    }
  } finally {
    clearTimeout(timer)
  }
}

export async function translateText(req: TranslateRequest): Promise<TranslateResult> {
  try {
    const res = await callSingleProvider(req, req.model, req.credentials)
    return { ...res, usedFallback: false }
  } catch (err) {
    if (!req.fallback) throw err
    const fb = await callSingleProvider(req, req.fallback.model, req.fallback.credentials)
    return { ...fb, usedFallback: true }
  }
}
