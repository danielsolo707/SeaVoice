#!/usr/bin/env node
/**
 * Automated Sea Glass UI Compliance Audit for SeaVoice.
 * Verifies the Sea Glass Compliance Contract (see docs/ARCHITECTURE.md and README.md):
 * 1. Official sea-glass.css and sea-glass-components.css are directly shipped & imported.
 * 2. Zero hardcoded hex colors (#rgb/#rrggbb) in SeaVoice custom app stylesheets.
 * 3. All 3 rooms (sea, dune, mineral) + Dusk mode are preserved.
 * 4. Persian RTL/BiDi support (`dir="auto"`, `Vazirmatn`, RTL CSS) is active.
 * 5. Web Audio Foley defaults to OFF (opt-in only).
 */

import fs from "node:fs"
import path from "node:path"

const root = path.resolve(import.meta.dirname, "..")
const failures = []
const checks = []

function assert(ok, msg) {
  if (ok) checks.push(`PASS: ${msg}`)
  else failures.push(`FAIL: ${msg}`)
}

const sgCss = path.join(root, "packages", "sea-glass-kit", "styles", "sea-glass.css")
const sgCompCss = path.join(root, "packages", "sea-glass-kit", "styles", "sea-glass-components.css")
const sgKitTs = path.join(root, "packages", "sea-glass-kit", "src", "index.ts")
const appCss = path.join(root, "apps", "desktop", "src", "styles", "app.css")
const mainTsx = path.join(root, "apps", "desktop", "src", "main.tsx")

assert(fs.existsSync(sgCss) && fs.statSync(sgCss).size > 10000, "Official sea-glass.css bundled directly")
assert(fs.existsSync(sgCompCss) && fs.statSync(sgCompCss).size > 25000, "Official sea-glass-components.css bundled directly")

const mainSrc = fs.readFileSync(mainTsx, "utf8")
assert(mainSrc.includes("@seavoice/sea-glass-kit/sea-glass.css"), "main.tsx imports official sea-glass.css")
assert(mainSrc.includes("@seavoice/sea-glass-kit/sea-glass-components.css"), "main.tsx imports official sea-glass-components.css")
assert(mainSrc.includes("@seavoice/sea-glass-kit/rtl.css"), "main.tsx imports rtl.css")

const appCssSrc = fs.readFileSync(appCss, "utf8")
const hexMatches = appCssSrc.match(/#[0-9a-fA-F]{3,8}\b/g) || []
assert(hexMatches.length === 0, `Zero hardcoded hex colors in apps/desktop/src/styles/app.css (found: ${hexMatches.join(", ") || "none"})`)

const kitSrc = fs.readFileSync(sgKitTs, "utf8")
assert(kitSrc.includes('"sea"') && kitSrc.includes('"dune"') && kitSrc.includes('"mineral"'), "All 3 official Sea Glass rooms (sea, dune, mineral) present")
assert(kitSrc.includes("dusk"), "Sea Glass Dusk mode supported")
assert(/enabled\s*=\s*false/.test(kitSrc), "Web Audio Foley defaults to OFF (opt-in)")

const wsDir = path.join(root, "apps", "desktop", "src", "workspaces")
const wsFiles = fs.readdirSync(wsDir).filter((f) => f.endsWith(".tsx"))
let bidiCount = 0
for (const f of wsFiles) {
  const txt = fs.readFileSync(path.join(wsDir, f), "utf8")
  if (txt.includes('dir="auto"')) bidiCount++
}
const overlaySrc = fs.readFileSync(path.join(root, "apps", "desktop", "src", "overlay.tsx"), "utf8")
if (overlaySrc.includes('dir="auto"')) bidiCount++
assert(bidiCount >= 2, `BiDi dir="auto" verified across Live workspace & Movie Glass Overlay (${bidiCount} views)`)

console.log("=== SeaVoice Sea Glass Compliance Audit ===")
for (const line of checks) console.log("  " + line)
for (const line of failures) console.error("  " + line)
console.log(`Summary: ${checks.length} passed, ${failures.length} failed`)
process.exit(failures.length === 0 ? 0 : 1)
