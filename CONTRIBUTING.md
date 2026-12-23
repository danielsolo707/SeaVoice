# Contributing to SeaVoice

Thank you for your interest in improving **SeaVoice**!

## Development Setup (Windows 10/11)

1. Install **Rust** (`rustup`, MSVC x64 toolchain), **Bun** (`1.2+`), **FFmpeg** (on `PATH`), and optionally **uv** + Python 3.12.
2. Clone and bootstrap:
   ```powershell
   git clone https://github.com/danielsolo707/SeaVoice.git
   cd SeaVoice
   bun install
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
# 1. TypeScript & Bun package tests + production UI build
bun run typecheck
bun test packages/
bun run build:ui

# 2. Automated Sea Glass UI Compliance Audit
node scripts/audit-seaglass.mjs

# 3. Rust workspace tests (including pure-Rust transcribe.cpp engine)
cargo test -p engine-core -p engine-audio -p engine-native-win -p engine-transcribe -p engine-daemon

# 4. Build desktop app (optional: add --features engine-transcribe/vulkan when Vulkan SDK is installed)
cargo build --manifest-path apps/desktop/src-tauri/Cargo.toml
```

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
