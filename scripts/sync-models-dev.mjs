#!/usr/bin/env node
/**
 * Sync the full models.dev v2 catalog + sanitized monochrome provider SVG logos
 * into SeaVoice (crates/engine-providers/assets/* and apps/desktop/public/provider-logos/*).
 *
 * Usage:
 *   node scripts/sync-models-dev.mjs --help
 *   node scripts/sync-models-dev.mjs --live
 *   node scripts/sync-models-dev.mjs --source <path-or-url> --logos-dir <dir>
 *   node scripts/sync-models-dev.mjs --models-dev-dir <checkout> --source <path-or-url>
 *   node scripts/sync-models-dev.mjs --check
 */

import fs from "node:fs"
import path from "node:path"
import zlib from "node:zlib"
import crypto from "node:crypto"
import { fileURLToPath } from "node:url"

const __filename = fileURLToPath(import.meta.url)
const __dirname = path.dirname(__filename)
const ROOT = path.resolve(__dirname, "..")

const LIVE_V2_URL =
  "https://models.dev/experimental/v2.0/api.json?type=chat,transcription,speech,realtime,embedding,image,video,decision&include=openai-codex,openai-chatgpt,google-ai-plan"

const ASSETS_DIR = path.join(ROOT, "crates", "engine-providers", "assets")
const OVERLAY_PATH = path.join(ASSETS_DIR, "voice-overlay.json")
const OUT_GZ = path.join(ASSETS_DIR, "models-dev.v2.json.gz")
const OUT_META = path.join(ASSETS_DIR, "meta.json")
const OUT_LOGOS = path.join(ROOT, "apps", "desktop", "public", "provider-logos")

const USAGE = `Sync the models.dev v2 catalog and validated provider SVG logos into SeaVoice.

Usage:
  node scripts/sync-models-dev.mjs [options]

Options:
  --source <path|url>     models.dev v2 keyed-provider catalog JSON snapshot or URL
  --logos-dir <dir>       Directory containing <provider>/logo.svg files
  --models-dev-dir <dir>  models.dev checkout root (derives <dir>/providers)
  --live                  Fetch the current models.dev v2 catalog URL
  --check                 Validate and report metadata without writing files
  -h, --help              Show this help

Environment:
  SEAVOICE_MODELS_DEV_SOURCE     Default for --source (path or URL)
  SEAVOICE_MODELS_DEV_LOGOS_DIR  Default for --logos-dir
  MODELS_DEV_DIR                 Default for --models-dev-dir

Defaults:
  Catalog source: the live models.dev v2 URL when --source/SEAVOICE_MODELS_DEV_SOURCE is unset.
  Logos directory: <models-dev-dir>/providers when a checkout is set, otherwise the existing
                   apps/desktop/public/provider-logos directory is revalidated in place.
`

function failUsage(message) {
  console.error(`Error: ${message}\n`)
  console.error(USAGE)
  process.exit(2)
}

function parseArgs(argv) {
  const opts = { help: false, live: false, check: false }
  for (let i = 0; i < argv.length; i++) {
    const raw = argv[i]
    const eq = raw.indexOf("=")
    const flag = eq >= 0 ? raw.slice(0, eq) : raw
    const inlineValue = eq >= 0 ? raw.slice(eq + 1) : undefined
    const takeValue = () => {
      if (inlineValue !== undefined) {
        if (!inlineValue) failUsage(`${flag} requires a value`)
        return inlineValue
      }
      const next = argv[i + 1]
      if (next === undefined || next.startsWith("--")) failUsage(`${flag} requires a value`)
      i++
      return next
    }
    if (flag === "--help" || flag === "-h") opts.help = true
    else if (flag === "--live") opts.live = true
    else if (flag === "--check") opts.check = true
    else if (flag === "--source") opts.source = takeValue()
    else if (flag === "--logos-dir") opts.logosDir = takeValue()
    else if (flag === "--models-dev-dir") opts.modelsDevDir = takeValue()
    else failUsage(`Unknown option: ${raw}`)
  }
  return opts
}

// Strict allowlist ported directly from models.dev/packages/core/src/logo.ts.
const SVG_ELEMENTS = new Set([
  "svg", "g", "path", "rect", "circle", "ellipse", "line", "polyline", "polygon",
  "defs", "clipPath", "mask", "linearGradient", "radialGradient", "stop", "pattern",
  "use", "symbol", "title", "desc", "text", "tspan", "image", "style", "sodipodi:namedview",
])
const SVG_ATTRS = new Set([
  "xmlns", "xmlns:xlink", "xmlns:svg", "xmlns:inkscape", "xmlns:sodipodi", "xml:space",
  "version", "id", "class", "style", "type", "role", "aria-label", "aria-hidden",
  "focusable", "data-name", "viewBox", "preserveAspectRatio", "enable-background",
  "width", "height", "x", "y", "x1", "y1", "x2", "y2", "dx", "dy", "cx", "cy", "r",
  "rx", "ry", "fx", "fy", "d", "points", "transform", "href", "xlink:href", "fill",
  "fill-rule", "fill-opacity", "stroke", "stroke-width", "stroke-linecap",
  "stroke-linejoin", "stroke-miterlimit", "stroke-dasharray", "stroke-dashoffset",
  "stroke-opacity", "opacity", "color", "display", "visibility", "clip-path",
  "clip-rule", "clipPathUnits", "mask", "maskUnits", "maskContentUnits", "offset",
  "stop-color", "stop-opacity", "gradientUnits", "gradientTransform", "spreadMethod",
  "patternUnits", "patternContentUnits", "patternTransform", "shape-rendering",
  "vector-effect", "paint-order", "font-family", "font-size", "font-weight",
  "letter-spacing", "text-anchor", "dominant-baseline", "pagecolor", "bordercolor",
  "borderopacity",
])
const SVG_TOKEN =
  /([^<]+)|(<\?xml[^<>?]*\?>)|(<!DOCTYPE svg[^<>[\]]*>)|(<!--(?:(?!--)[^<>])*-->)|<\/([A-Za-z][\w:.-]*)\s*>|<([A-Za-z][\w:.-]*)((?:\s+[A-Za-z][\w:.-]*\s*=\s*(?:"[^"<&]*"|'[^'<&]*'))*)\s*(\/?)>/y
const SVG_ATTR = /([A-Za-z][\w:.-]*)\s*=\s*(?:"([^"]*)"|'([^']*)')/g
const SAFE_HREF = /^(#[\w.:-]+|data:image\/(png|jpeg|gif|webp);base64,[A-Za-z0-9+/=\s]*)$/

function validateLogoSvg(svg) {
  const errors = []
  const stack = []
  let root = ""
  SVG_TOKEN.lastIndex = 0
  while (SVG_TOKEN.lastIndex < svg.length) {
    const at = SVG_TOKEN.lastIndex
    const match = SVG_TOKEN.exec(svg)
    if (!match) {
      errors.push(`unsupported markup at ${JSON.stringify(svg.slice(at, at + 40))}`)
      break
    }
    const [, text, , , , close, open, attributes, selfClosing] = match
    if (text !== undefined) {
      if (text.includes("&")) errors.push("entities are not allowed")
      if (stack.at(-1) === "style" && (/[@\\]/.test(text) || /url\(\s*(?!['"]?#)/i.test(text))) {
        errors.push("unsafe CSS in <style>")
      }
      continue
    }
    if (close) {
      if (stack.pop() !== close) errors.push(`unexpected </${close}>`)
      continue
    }
    if (!open) continue
    if (!root) root = open
    if (!SVG_ELEMENTS.has(open)) errors.push(`<${open}> is not allowed`)
    for (const attr of (attributes || "").matchAll(SVG_ATTR)) {
      const name = attr[1]
      const value = attr[2] ?? attr[3] ?? ""
      if (!SVG_ATTRS.has(name) && !/^(inkscape|sodipodi):/.test(name)) {
        errors.push(`attribute ${name} on <${open}> is not allowed`)
      }
      if ((name === "href" || name === "xlink:href") && !SAFE_HREF.test(value.trim())) {
        errors.push(`unsafe ${name} value`)
      }
      if (name === "style" && (/[@\\]/.test(value) || /url\(\s*(?!['"]?#)/i.test(value))) {
        errors.push("unsafe inline style")
      }
      if (/url\(\s*(?!['"]?#)/i.test(value)) {
        errors.push(`external url() in ${name}`)
      }
    }
    if (!selfClosing) stack.push(open)
  }
  if (root !== "svg") errors.push("root element must be <svg>")
  if (stack.length > 0) errors.push(`unclosed <${stack.at(-1)}>`)
  return errors
}

// Clean monochrome currentColor SVGs for SeaVoice voice-overlay providers missing from models.dev.
const OVERLAY_LOGOS = {
  deepgram: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round"><path d="M5 10v4M9 6v12M13 3v18M17 8v8M20 11v2"/></svg>`,
  soniox: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="12" r="8"/><path d="M8.5 12c1.2-2.8 2.3-2.8 3.5 0s2.3 2.8 3.5 0"/></svg>`,
  assemblyai: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M4 18 10.5 5h3L20 18"/><path d="M7.5 13.5h9"/></svg>`,
  cartesia: `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round"><path d="M17.5 7.2a7 7 0 1 0 0 9.6"/><circle cx="15" cy="12" r="2" fill="currentColor" stroke="none"/></svg>`,
}

async function loadRawCatalog(source) {
  if (/^https?:\/\//i.test(source)) {
    const resp = await fetch(source, { headers: { "User-Agent": "SeaVoice-Sync/0.2" } })
    if (!resp.ok) throw new Error(`HTTP ${resp.status} fetching ${source}`)
    const text = await resp.text()
    return { source, data: JSON.parse(text) }
  }
  const resolved = path.resolve(source)
  if (!fs.existsSync(resolved)) {
    throw new Error(`Catalog source not found: ${source}`)
  }
  const text = fs.readFileSync(resolved, "utf8")
  let data
  try {
    data = JSON.parse(text)
  } catch (err) {
    throw new Error(`Failed to parse catalog JSON from ${source}: ${err.message}`)
  }
  if (
    data &&
    typeof data === "object" &&
    !Array.isArray(data) &&
    Array.isArray(data.data) &&
    Object.keys(data).length <= 2
  ) {
    throw new Error(
      `Source ${source} looks like the models.dev v1 format ({"data":[...]}); provide a models.dev v2 keyed-provider snapshot or use --live.`,
    )
  }
  return { source, data }
}

function mergeVoiceOverlay(catalog) {
  if (!fs.existsSync(OVERLAY_PATH)) return catalog
  const overlay = JSON.parse(fs.readFileSync(OVERLAY_PATH, "utf8"))
  for (const [pid, prov] of Object.entries(overlay)) {
    if (!catalog[pid] || typeof catalog[pid] !== "object") {
      catalog[pid] = prov
      continue
    }
    const dst = catalog[pid]
    if (!dst.models || typeof dst.models !== "object") dst.models = {}
    for (const [mid, model] of Object.entries(prov.models || {})) {
      if (!dst.models[mid]) dst.models[mid] = model
    }
    if (!Array.isArray(dst.env) || dst.env.length === 0) dst.env = prov.env || []
    if (!dst.doc && prov.doc) dst.doc = prov.doc
  }
  return catalog
}

function computeStats(catalog) {
  const types = {}
  let modelCount = 0
  let apiCount = 0
  for (const prov of Object.values(catalog)) {
    if (!prov || typeof prov !== "object" || !prov.models) continue
    for (const model of Object.values(prov.models)) {
      if (!model || typeof model !== "object") continue
      modelCount++
      const t = model.type || "chat"
      types[t] = (types[t] || 0) + 1
      apiCount += Object.keys(model.api || {}).length
    }
  }
  return {
    provider_count: Object.keys(catalog).length,
    model_count: modelCount,
    api_endpoint_count: apiCount,
    types,
  }
}

async function main() {
  const opts = parseArgs(process.argv.slice(2))
  if (opts.help) {
    console.log(USAGE)
    return
  }
  const checkOnly = opts.check
  const envSource = (process.env.SEAVOICE_MODELS_DEV_SOURCE || "").trim()
  const envLogosDir = (process.env.SEAVOICE_MODELS_DEV_LOGOS_DIR || "").trim()
  const envModelsDevDir = (process.env.MODELS_DEV_DIR || "").trim()
  const source = opts.live ? LIVE_V2_URL : opts.source || envSource || LIVE_V2_URL
  const modelsDevDir = opts.modelsDevDir || envModelsDevDir
  const explicitLogosDir = opts.logosDir || envLogosDir
  const logosDirExplicit = Boolean(explicitLogosDir || modelsDevDir)
  const logosDir = explicitLogosDir || (modelsDevDir ? path.join(modelsDevDir, "providers") : OUT_LOGOS)
  if (logosDirExplicit && !fs.existsSync(logosDir)) {
    throw new Error(`Logos directory not found: ${logosDir}`)
  }
  const { source: resolvedSource, data } = await loadRawCatalog(source)
  if (!data || typeof data !== "object" || Object.keys(data).length < 50) {
    throw new Error("Catalog looks empty or invalid")
  }

  mergeVoiceOverlay(data)
  const stats = computeStats(data)
  const jsonBytes = Buffer.from(JSON.stringify(data), "utf8")
  const gzBytes = zlib.gzipSync(jsonBytes, { level: 9 })
  const sha256 = crypto.createHash("sha256").update(jsonBytes).digest("hex")

  // Validate and collect provider SVGs.
  const validLogos = new Map()
  const rejectedLogos = []
  if (fs.existsSync(logosDir)) {
    for (const entry of fs.readdirSync(logosDir, { withFileTypes: true })) {
      if (!entry.isDirectory()) continue
      const svgPath = path.join(logosDir, entry.name, "logo.svg")
      if (!fs.existsSync(svgPath)) continue
      const svg = fs.readFileSync(svgPath, "utf8").trim()
      const errs = validateLogoSvg(svg)
      if (errs.length > 0) {
        rejectedLogos.push({ id: entry.name, errors: errs })
        continue
      }
      validLogos.set(entry.name, svg)
    }
  }
  // Reuse ollama-cloud icon for local ollama if present.
  if (!validLogos.has("ollama") && validLogos.has("ollama-cloud")) {
    validLogos.set("ollama", validLogos.get("ollama-cloud"))
  }
  for (const [id, svg] of Object.entries(OVERLAY_LOGOS)) {
    if (!validLogos.has(id)) {
      const errs = validateLogoSvg(svg)
      if (errs.length > 0) throw new Error(`Overlay logo ${id} failed validation: ${errs.join(", ")}`)
      validLogos.set(id, svg)
    }
  }

  const meta = {
    schema_version: 2,
    source: /^https?:\/\//i.test(resolvedSource) ? resolvedSource : path.basename(resolvedSource),
    generated_at: new Date().toISOString(),
    sha256,
    raw_bytes: jsonBytes.length,
    gz_bytes: gzBytes.length,
    ...stats,
    logo_count: validLogos.size,
    rejected_logos: rejectedLogos.length,
  }

  if (checkOnly) {
    console.log("CHECK OK:", JSON.stringify({ ...meta, rejected_logo_ids: rejectedLogos.map((r) => r.id) }, null, 2))
    return
  }

  fs.mkdirSync(ASSETS_DIR, { recursive: true })
  fs.mkdirSync(OUT_LOGOS, { recursive: true })

  // Clean stale SVGs before copying fresh validated set.
  for (const f of fs.readdirSync(OUT_LOGOS)) {
    if (f.endsWith(".svg")) fs.unlinkSync(path.join(OUT_LOGOS, f))
  }
  for (const [id, svg] of validLogos.entries()) {
    // Only allow safe lowercase filename characters.
    if (!/^[a-z0-9._-]+$/i.test(id)) continue
    fs.writeFileSync(path.join(OUT_LOGOS, `${id}.svg`), svg, "utf8")
  }

  fs.writeFileSync(OUT_GZ, gzBytes)
  fs.writeFileSync(OUT_META, JSON.stringify(meta, null, 2) + "\n", "utf8")

  console.log("Synced models.dev catalog:", JSON.stringify(meta, null, 2))
  if (rejectedLogos.length > 0) {
    console.warn("Rejected unsafe/unsupported SVGs:", rejectedLogos.map((r) => `${r.id}: ${r.errors[0]}`))
  }
}

main().catch((err) => {
  console.error(err)
  process.exit(1)
})
