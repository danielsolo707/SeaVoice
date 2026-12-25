<div align="center">

<img src="docs/images/seavoice-icon.png" alt="SeaVoice Icon" width="112" height="112" />

# SeaVoice

### Pure-Rust Real-Time Live Subtitle Translation · Native `transcribe.cpp` · 21 Pinned GGUF Models · Movie Glass Overlay

**A fast, focused Windows desktop live-translation studio built with Rust, Tauri v2, SolidJS, authentic [Sea Glass UI](https://github.com/danielsolo707/sea-glass-ui), pure-Rust [`transcribe.cpp`](https://github.com/anomalyco/transcribe.cpp) + Silero VAD v6.2 (zero Python runtime!), headless LM Studio auto-connect, and a 341-provider cloud catalog with OAuth, multi-account DPAPI Vault v2 & usage budgets.**

[![License: MIT](https://img.shields.io/badge/License-MIT-45c9c1.svg?style=flat-square)](LICENSE)
[![Engine: Pure Rust](https://img.shields.io/badge/Speech%20Engine-transcribe.cpp%20(Pure%20Rust)-e5845e.svg?style=flat-square)](crates/engine-transcribe/)
[![UI: Sea Glass](https://img.shields.io/badge/Design-Sea%20Glass%20UI%20(10%2F10%20Audit)-76d7c4.svg?style=flat-square)](https://github.com/danielsolo707/sea-glass-ui)
[![Platform: Windows 11](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-4b7ec4.svg?style=flat-square)](#quick-start)
[![Python Required](https://img.shields.io/badge/Python%20Required-Zero-2ea87e.svg?style=flat-square)](#pure-rust-speech-engine)

[Highlights](#-why-seavoice) · [Pure-Rust Speech Engine](#-pure-rust-speech-engine) · [Movie Glass Overlay](#-movie-glass-overlay--live-pipeline) · [Architecture](#-architecture) · [Quick Start](#-quick-start) · [Vulkan GPU Setup](#-optional-vulkan-gpu-acceleration)

</div>

---

<p align="center">
  <img src="docs/images/hero-live-day.png" alt="SeaVoice Live Subtitles Workspace in Sea Room Day Mode" width="100%" />
</p>

<p align="center">
  <img src="docs/images/compute-hub-cloud-api.png" alt="SeaVoice Compute & Models workspace with Cloud APIs Vault and ordered Fallback Chain" width="100%" />
  <em>Compute &amp; Models workspace — local engines or the 341-provider Cloud APIs Vault (DPAPI-encrypted), with the ordered fallback chain managed from the dedicated Fallback Models settings page.</em>
</p>

---

## ✨ Why SeaVoice?

Most live subtitle apps either force you into slow Python/Electron bundles eating hundreds of MBs of RAM, lock you into one cloud API, or ship broken model downloaders.

**SeaVoice focuses 100% on Live Translate** with a pure-Rust engine (`crates/engine-transcribe`) and a calm, tactile **Sea Glass UI**:

| Capability | SeaVoice (`v0.2.0` Pure-Rust Focus) | Typical Electron / Python Tools |
|---|---|---|
| **Speech Recognition Engine** | **In-process Rust `transcribe.cpp` + `Silero VAD v6.2`** *(zero Python!)* | External Python / PyTorch subprocess |
| **Model Integrity & Catalog** | **21 pinned Hex GGUF models** + SHA-256 receipts + resumable `.gguf.partial` | Unverified HF snapshots |
| **Local Cache Interop** | **Read-only reuse of `%LOCALAPPDATA%\hex\models\`** + HF cache scan + `Add model file...` | Duplicate multi-GB downloads |
| **Local LLM Translation** | **Headless LM Studio auto-start & auto-load** (`lms`) + Ollama / `llama-server` | Manual server setup |
| **Cloud Translation / ASR** | **341 providers / 11,957 models** (embedded models.dev v2 catalog) · multi-account **DPAPI Vault v2** · OAuth presets · custom endpoints | Single vendor lock-in |
| **Right-to-Left (Persian/Arabic)** | **First-class native RTL + BiDi** (`Vazirmatn` + `dir="auto"`) | Broken punctuation / LTR only |
| **GPU Prerequisite UX** | **In-app Vulkan SDK probe, warning, resumable LunarG downloader & `winget` launcher** | Cryptic build/runtime failures |

---

## ⚡ Pure-Rust Speech Engine

Inspired by and directly matching [**Hex**](https://github.com/anomalyco/hex)'s native architecture (`anomalyco/transcribe.cpp` v0.6.0):

- **No Runtime Python**: Speech-to-text and Voice Activity Detection run entirely in-process inside the Rust daemon via `crates/engine-transcribe`; the app requires no Python runtime or subprocesses (the legacy GPU worker was deleted in v0.2.0; the only Python file in the repository is the optional developer-only icon-generation script `scripts/gen_app_icon.py`). Typical RAM use measured in real use is **~42 MB**.
- **21 Pinned GGUF Models**: Exact HuggingFace repo, commit revision, byte size, SHA-256 hash, speed/accuracy benchmarks, and Hex's exact `choices_for_language(lang)` 3-column comparison matrix (`Parakeet Unified English`, `Qwen3-ASR 0.6B / 1.7B`, `Whisper large-v3-turbo`, `Cohere Transcribe 2`, `GigaAM v3`, `Granite Speech 5`, and more).
- **Silero VAD v6.2 GGUF (`1.2 MB`)**: Ultra-fast speech gate drops silence, music, and digital noise before calling ASR (`MIN_SPEECH_MS = 160`, `THRESHOLD = 0.4`).
- **Read-Only Shared Hex Cache**: Models already verified in `%LOCALAPPDATA%\hex\models\` appear immediately as **`Shared from Hex`** without re-downloading or modifying Hex's directory.
- **Custom GGUF Import & HF Scanner**: Scan `~/.cache/huggingface/hub` headers safely or click **`Add model file...`** to validate GGUF v2/v3 headers and import any compatible local `.gguf` file.
- **Resumable Mirror Downloads**: Single-file HTTP Range resume into `.gguf.partial` with `HF_ENDPOINT` override + automatic `hf-mirror.com` fallback, full SHA-256 verification before atomic promotion, live SSE MB/s progress, and instant Cancel/Clean.
- **Quality & Safety Filters**: Automatic trailing subtitle-credit & silence-phrase stripping, Qwen3-ASR `zh` code-switching fix, `ParakeetVocabulary` bias (`boost = 1.5`), and strict single-active-model memory discipline (`session` dropped before `model`).

---

## 🎬 Movie Glass Overlay & Live Pipeline

- **Per-App Windows Audio Gate (`CoreAudio`)**: Target a specific app (`vlc.exe`, `chrome.exe`, etc.) alongside WASAPI loopback capture, progressive/adaptive silence splitting, backtrack valley splitting, hot-swap watchdog, and dBFS + Peak-Hold metering.
- **Non-Blocking Streaming Translation**: Parallel async dispatcher (semaphore 3) with SSE token-by-token streaming, dialogue `context_turns`, LRU translation cache, `detect_repetition_loop` protection, 4 prompt presets (`Anime/Movies`, `Daily`, `Esports`, `Technical`) + custom system prompt, and a streaming fallback provider chain with per-route cooldowns — temporary failover first, and auto-promotion of the working fallback to primary after 4 consecutive primary failures (the old primary is demoted to the end of the chain). Switching models mid-session re-dispatches queued/in-flight lines under the new config, and pronoun-gender fidelity repairs ASR `tā` (他/她) errors so women are not translated as "him".
- **Floating Movie Glass Overlay**: Translucent frosted glass synced live with `Sea` / `Dune` / `Mineral` rooms and `Day` / `Dusk` mode, click-through lock, `Swap Order`, custom colors, geometry persistence, `Reset Position`, and global Windows hotkeys (`Ctrl+Alt+P/L/H/M/C`).
- **Session Tools**: Live search, Favorites (`★`), **AI Summary**, **History** browser, **Export (`SRT`, `VTT`, `JSONL`, `TXT`)**, automatic transcript bundle save on stop, **OBS Browser Source (SSE)**, **LAN SVG QR Companion**, and **AnkiConnect v6**.

---

## 🏗 Architecture

```mermaid
flowchart TB
    subgraph UI["Layer 1: Tauri v2 + SolidJS + Authentic Sea Glass UI"]
        MAIN["Focused Studio Window\n(Live · Compute & Models · 6-Tab Settings + Ctrl+K Quick Switcher)"]
        PICKER["Hex-Style 21-Model Picker (Portal)\n(3-Col Compare · All 21 Models · Add model file... · Integrity)"]
        OVL["Movie Glass Overlay\n(Draggable · Click-Through · Day/Dusk Sync · BiDi RTL)"]
        WEB["OBS Browser Source (SSE) & LAN Mobile QR Companion"]
    end

    subgraph RUST["Layer 2: Native Rust Engine Daemon (Zero Python Runtime!)"]
        AUD["engine-audio (cpal WASAPI)\nLoopback + Mic · 16kHz Resampler · Adaptive VAD · Peak Meter"]
        ASR["engine-transcribe (transcribe.cpp v0.6.0)\n21 Pinned GGUFs · Silero VAD v6.2 · GGUF Header Scanner · SHA-256 Downloader"]
        CORE["engine-core\nLocalAgreement-2 · Consensus Lock · Hallucination Filter · Redactor"]
        PROV["engine-providers (models.dev v2 catalog)\n341 Providers · 11,957 Models · Multi-Account DPAPI Vault v2 · OAuth PKCE/Device · Budgets"]
        WIN["engine-native-win (Pure WinRT / COM / Win32)\nCoreAudio Per-App Sessions · Movie Hotkeys · DPAPI · Win32 Dialogs"]
        DB["engine-storage\nSQLite WAL + FTS5 BM25 · Usage/Cost Ledger · SRT/VTT/JSONL/TXT Export · MCP stdio"]
    end

    subgraph MESH["Layer 3: Translation Backends"]
        T1["Local LLM\nHeadless LM Studio (lms) · Ollama · llama-server GGUF"]
        T2["Cloud APIs (models.dev catalog)\n341 Providers · OAuth / API Keys · Automatic Fallback"]
    end

    UI <-->|"HTTP / SSE / Tauri IPC"| RUST
    RUST <-->|"Local HTTP SSE Streaming"| T1
    RUST <-->|"HTTPS (Clean Headers + SSRF Guard + Fallback)"| T2
```

**Cloud Provider Engine (`crates/engine-providers`)**: embeds the **models.dev v2 catalog** (**341 providers**, **11,957 models**, **15,253 API endpoints**, **334 validated monochrome SVG logos**) plus a voice overlay; multi-account **DPAPI Vault v2** (lossless v1 migration, 429/402 cooldown rotation); OAuth 2.0 presets (OpenRouter PKCE, ChatGPT browser/device, GitHub Copilot, GitLab, xAI, Poe, DigitalOcean); multi-protocol request/SSE handling; SSRF-guarded custom OpenAI/Anthropic-compatible endpoints; usage-cost ledger with session/daily budget caps and Privacy Mode.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the complete crate map, REST/SSE API contract, SQLite FTS5 schema, and security model.

---

## 🚀 Quick Start

### Download (Windows 10/11, recommended)

1. Download the latest **`SeaVoice-vX.Y.Z-win64.zip`** from [GitHub Releases](https://github.com/danielsolo707/SeaVoice/releases/latest).
2. Unzip it anywhere and double-click **`SeaVoice.exe`** (or `Launch-SeaVoice.bat`). No installer, no Python, no build tools.
3. Pick your languages in **Live** and click **Start Listening**. Speech models download inside the app on first use.

> Windows SmartScreen may warn because the portable build is not code-signed yet: choose **More info → Run anyway** if you downloaded it from this repository's Releases page.

### Build from Source (Windows 10/11)

**Prerequisites:** [Rust](https://rustup.rs/) (`1.85+` MSVC), [Bun](https://bun.sh/) (`1.2+`), Visual Studio Build Tools (`CMake` + `Ninja`), and optionally **Vulkan SDK** for GPU decoding.

```powershell
git clone https://github.com/danielsolo707/SeaVoice.git
cd SeaVoice

# 1. Install TypeScript dependencies & build the Sea Glass UI
bun install
bun run build:ui

# 2. Build desktop app (embeds pure-Rust transcribe.cpp & Silero VAD v6.2)
cargo build --manifest-path apps/desktop/src-tauri/Cargo.toml

# 3. Run SeaVoice Desktop
.\target\debug\seavoice-desktop.exe
```

**Release build:** Run `bun run build:ui` first (because `apps/desktop/src-tauri/build.rs` does not run `beforeBuildCommand` when calling `cargo build` directly), then `cargo build --release -p seavoice-cli -p seavoice-desktop`, and finally `.\scripts\package-release.ps1` to produce `dist-release\SeaVoice-vX.Y.Z-win64.zip` (desktop + CLI + bundled VC++ runtime DLLs) with `SHA256SUMS.txt` checksums.

### Optional Vulkan GPU Acceleration

Out of the box, `engine-transcribe` compiles cleanly for **CPU (Release/AVX2)** with zero SDK friction. If you have an NVIDIA / AMD / Intel GPU and want **Vulkan GPU-accelerated decoding**:

1. Open **Compute & Models → Local → Status & Hardware**.
2. SeaVoice automatically detects missing **Vulkan SDK (`glslc.exe`)** and displays an amber prerequisite banner with:
   - **Download Vulkan SDK** (resumable official LunarG Windows installer download with PE magic check & **Run Installer** button),
   - **winget** (opens `winget install --id KhronosGroup.VulkanSDK`), and
   - **Official Page** (`https://vulkan.lunarg.com/sdk/home#windows`).
3. After installing the SDK, rebuild with `--features engine-transcribe/vulkan`.

---

## 🌊 Authentic Sea Glass UI

SeaVoice consumes [`danielsolo707/sea-glass-ui`](https://github.com/danielsolo707/sea-glass-ui) directly:
- Genuine frosted glass surfaces (`.sg` + 12 pigment slots) with single light-source cursor tracking and caustic ripples.
- **Full-Viewport `<Portal>` Modals**: All overlays (`SettingsModal`, `SpeechModelPickerModal`, `StartupSplash`, `History`, `AI Summary`) mount directly on `document.body` so frosted backdrop blur covers 100% of the window uniformly—never clipped by panel stacking contexts.
- All **3 curated rooms** (`Sea`, `Dune`, `Mineral`) plus **Dusk** twilight mode, **English / Persian (RTL) / Chinese** localization, opt-in Web Audio Foley (default OFF), and automated verification via [`scripts/audit-seaglass.mjs`](scripts/audit-seaglass.mjs) (`10/10` pass, zero hardcoded hex colors in `app.css`).

---

## 🧪 Verification & Quality Gates

```powershell
# TypeScript typecheck, package tests & production UI build
bun run typecheck
bun run test:ts
bun run build:ui

# Automated Sea Glass UI compliance audit
bun run audit:seaglass

# Pure-Rust workspace unit & integration tests
# (includes engine-providers, engine-storage, engine-local-models & transcribe.cpp)
cargo test --workspace --exclude seavoice-desktop

# Desktop (Tauri) compile check
cargo check -p seavoice-desktop

# Headless Golden Eval suite (static check or full suite against the built daemon)
bun run eval:golden --static-only
cargo build -p seavoice-cli
bun run eval:golden --bin target/debug/seavoice.exe
```

---

## 🤖 Built-in CLI & MCP Server

```powershell
seavoice serve --addr 127.0.0.1:8787              # Headless daemon + OBS Source + REST/SSE API
seavoice serve --addr 0.0.0.0:8787 --allow-lan    # Enable LAN Mobile QR Companion
seavoice mcp                                      # Read-only stdio MCP server for local transcripts
seavoice search "keyword"                         # BM25 FTS5 full-text search
seavoice catalog providers --modality chat        # Browse embedded models.dev v2 catalog
seavoice auth list                                # List DPAPI Vault v2 accounts (redacted hints only)
seavoice usage --range today                      # Cloud token, audio & estimated USD usage summary
```

---

## 🙏 Open-Source Acknowledgments

SeaVoice is licensed under the **MIT License** ([LICENSE](LICENSE)).

- [**sea-glass-ui**](https://github.com/danielsolo707/sea-glass-ui) (MIT) — Optical frosted glass design system, rooms, Dusk mode & Web Audio Foley.
- [**transcribe.cpp**](https://github.com/anomalyco/transcribe.cpp) & [**Hex**](https://github.com/anomalyco/hex) (MIT) — Pure-Rust GGML speech inference, Silero VAD v6.2, pinned GGUF catalog & model comparison UX.
- [**OpenCode**](https://github.com/anomalyco/opencode) & [**models.dev**](https://github.com/anomalyco/models.dev) (MIT) — Multi-provider engine patterns & embedded models.dev v2 model catalog.
- [**LiveTranslate**](https://github.com/danielsolo707/SeaVoice) — Inspiration for streaming movie subtitles, presets, and overlay interaction patterns.

---

<div align="center">
  Made with craftsmanship by <a href="https://github.com/danielsolo707">Daniel (danielsolo707)</a>
</div>
