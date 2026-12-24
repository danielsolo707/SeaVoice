# Contributing to SeaVoice

Thank you for your interest in improving **SeaVoice**!

## Development Setup (Windows 10/11)

1. Install **Rust** (`rustup`, `1.85+` MSVC x64 toolchain), **Bun** (`1.2+`), and **Visual Studio Build Tools** with the MSVC C++ toolchain, **CMake**, and **Ninja** (needed to compile the vendored `transcribe.cpp` speech engine). Install **Node.js 22+** only if you want to run the Node-based repository utilities (`audit:seaglass`, `sync:models-dev`). The **Vulkan SDK** is optional (GPU-accelerated decoding).
2. Clone and bootstrap:
   ```powershell
   git clone https://github.com/danielsolo707/SeaVoice.git
   cd SeaVoice
   bun install
   bun run build:ui   # creates apps/desktop/dist required by the Tauri desktop crate
   ```
3. Run the live development stack:
   ```powershell
   # Terminal 1 — Rust Engine Daemon
   cargo run -p seavoice-cli -- serve --addr 127.0.0.1:8787

   # Terminal 2 — SolidJS + Sea Glass UI dev server
   bun run dev:ui
   ```

## Quality Gates (Required Before Opening a PR)

Run all 4 verification suites and ensure zero errors and zero compiler warnings:

```powershell
# 1. TypeScript typecheck, package tests + production UI build
bun run typecheck
bun run test:ts
bun run build:ui

# 2. Automated Sea Glass UI Compliance Audit
bun run audit:seaglass

# 3. Rust workspace tests (all crates except the Tauri shell; includes engine-providers,
#    engine-storage, engine-local-models & pure-Rust transcribe.cpp)
cargo test --workspace --exclude seavoice-desktop

# 4. Desktop (Tauri) compile check / build (optional: add --features engine-transcribe/vulkan when Vulkan SDK is installed)
cargo check -p seavoice-desktop
cargo build --manifest-path apps/desktop/src-tauri/Cargo.toml
```

**Optional catalog sync tooling**: `scripts/sync-models-dev.mjs` reads a models.dev checkout and/or catalog snapshot from explicit arguments or environment variables (`MODELS_DEV_DIR`, `SEAVOICE_MODELS_DEV_SOURCE`, `SEAVOICE_MODELS_DEV_LOGOS_DIR`) and needs Node.js. Run `node scripts/sync-models-dev.mjs --help` for options.

## Non-Negotiable Engineering Rules

1. **Sea Glass UI Compliance**:
   - Never hardcode literal hex colors (`#...`) inside `apps/desktop/src/styles/app.css` or component styles. Always use official `@seavoice/sea-glass-kit` tokens and `.sg` pigment classes.
   - Preserve all 3 rooms (`sea`, `dune`, `mineral`), `Dusk` mode (dark twilight backdrop + frosted pastel surfaces with dark pigment ink), `dir="auto"` BiDi text isolation, and opt-in Web Audio Foley (default OFF).
2. **MIT License Hygiene**:
   - Never copy code from AGPL or GPL repositories. All code contributed to SeaVoice must be original or compatible with the MIT License.
3. **Zero PowerShell Spawns in Hot Paths**:
   - Use native Rust crates (`windows` / `windows-sys`) for WinRT, COM, Registry, and Win32 interactions instead of spawning `powershell.exe`.
4. **Secret Hygiene**:
   - Never log raw API keys, Bearer tokens, or proxy credentials—route all external error strings through `redact_secrets`.
   - Never commit `vault.v2.json`, `vault.json`, `daemon-token.txt`, or `.env*` files; the per-install daemon token is exposed to the UI only through Tauri IPC.
