<div align="center">

<img src="docs/images/seavoice-icon.png" alt="SeaVoice Icon" width="112" height="112" />

# SeaVoice

### Pure-Rust Real-Time Live Subtitle Translation · Bundled Vulkan GPU, `llama-server` & Per-Session Speaker Separation · Movie Glass Overlay

**A fast, zero-prerequisite Windows desktop live-translation studio built with Rust, Tauri v2, SolidJS, authentic [Sea Glass UI](https://github.com/danielsolo707/sea-glass-ui), pre-bundled Vulkan-accelerated [`transcribe.cpp`](https://github.com/anomalyco/transcribe.cpp) + Silero VAD v6.2 + `llama-server` + `WeSpeaker ResNet34-LM` per-session diarization (zero Python runtime, zero prerequisite downloads!), headless LM Studio auto-connect, and a 341-provider cloud catalog with OAuth, multi-account DPAPI Vault v2 & usage budgets.**

[![License: MIT](https://img.shields.io/badge/License-MIT-45c9c1.svg?style=flat-square)](LICENSE)
[![Engine: Pure Rust](https://img.shields.io/badge/Speech%20Engine-transcribe.cpp%20(Pure%20Rust)-e5845e.svg?style=flat-square)](crates/engine-transcribe/)
[![UI: Sea Glass](https://img.shields.io/badge/Design-Sea%20Glass%20UI%20(10%2F10%20Audit)-76d7c4.svg?style=flat-square)](https://github.com/danielsolo707/sea-glass-ui)
[![Platform: Windows 11](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-4b7ec4.svg?style=flat-square)](#quick-start)
[![Python Required](https://img.shields.io/badge/Python%20Required-Zero-2ea87e.svg?style=flat-square)](#pure-rust-speech-engine)
[![MCP Server](https://img.shields.io/badge/MCP-2025--11--25%20Read--Only-5b7cfa.svg?style=flat-square)](docs/MCP.md)
[![M8ven Score](https://m8ven.ai/badge/mcp/danielsolo707-seavoice-7na4js?v=65a50051f36d57448f9b1434f83f9747)](https://m8ven.ai/mcp/danielsolo707-seavoice-7na4js?s=readme)

[Highlights](#-why-seavoice) · [Pure-Rust Speech Engine](#-pure-rust-speech-engine) · [Movie Glass Overlay](#-movie-glass-overlay--live-pipeline) · [MCP Server](#-built-in-cli--mcp-server) · [Architecture](#-architecture) · [Quick Start](#-quick-start) · [Security](SECURITY.md)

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

| Capability | SeaVoice (`v0.3.4` Zero-Prerequisite Release) | Typical Electron / Python Tools |
|---|---|---|
| **Speech Recognition Engine** | **In-process Rust `transcribe.cpp` (Discrete Vulkan GPU → CPU auto-fallback) + bundled `Silero VAD v6.2`** *(zero Python!)* | External Python / PyTorch subprocess |
| **Audio Capture** | **System Loopback, Per-App CoreAudio Capture, Laptop/USB Microphone Only, or System + Mic** · polyphase anti-aliasing resampler · quiet mic normalization | Fragile system-only capture or crashes |
| **Speaker Separation** | **Bundled `WeSpeaker ResNet34-LM` (`engine-diarize`, DirectML GPU → CPU)** · silence-trimmed embeddings + pending-candidate clustering · strictly **per-session** (`Speaker 1/2/3`) | Heavy Python `pyannote` or none |
| **Local Model Download Manager** | **ComfyUI-style unified ASR + LLM GGUF manager** · custom URL downloads (SSRF + GGUF verified), live MB/s queue, local GGUF import, partial cleanup & 1-click Load & Use | Fragmented CLI / manual folder juggling |
| **Local Cache Interop** | **Read-only reuse of `%LOCALAPPDATA%\hex\models\`** + HF cache scan + `Add model file...` / `Import Local LLM` | Duplicate multi-GB downloads |
| **Local LLM Translation** | **Pre-bundled `llama-server` (`b13710`, discrete Vulkan GPU + CPU)** with auto-discovery & 1-click load for local GGUFs + headless LM Studio (`lms`) / Ollama | Manual server setup or broken local loading |
| **Cloud Translation / ASR** | **341 providers / 11,957 models** (embedded models.dev v2 catalog) · multi-account **DPAPI Vault v2** · OAuth presets · custom endpoints | Single vendor lock-in |
| **Right-to-Left (Persian/Arabic)** | **First-class native RTL + BiDi** (`Vazirmatn` + `dir="auto"`) | Broken punctuation / LTR only |
| **GPU & Runtime UX** | **Pre-bundled in the Release zip** — zero in-app SDK/runtime downloads, managed solely under **Settings → Local AI (`Runtime & Hardware`)** | Cryptic SDK installers / broken runtime downloads |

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

- **Per-App & Microphone Audio Capture (`CoreAudio` + `WASAPI`)**: Target a specific app (`vlc.exe`, `chrome.exe`, etc. via active-session-first multi-PID process loopback), capture **System Audio**, **Microphone Only (Laptop / USB)**, or **System + Mic** (with full WASAPI sample-format support and quiet laptop mic normalization), backed by a cached polyphase Blackman-sinc 16 kHz resampler, progressive/adaptive silence splitting, backtrack valley splitting, stale partial coalescing, hot-swap watchdog, and dBFS + Peak-Hold metering.
- **Non-Blocking Streaming Translation**: Parallel async dispatcher (semaphore 3) with SSE token-by-token streaming, dialogue `context_turns`, LRU translation cache, `detect_repetition_loop` protection, source-script/echo leak guard (`translation_looks_untranslated`, catching CJK leaks, pure-Chinese echoes in Japanese, and verbatim echoes with strict retry + automatic fallback), `POST /api/translate/batch` concurrent endpoint, 4 prompt presets (`Anime/Movies`, `Daily`, `Esports`, `Technical`) + custom system prompt, and a streaming fallback provider chain with per-route cooldowns — temporary failover first, and auto-promotion of the working fallback to primary after 4 consecutive primary failures (the old primary is demoted to the end of the chain). Switching models mid-session re-dispatches queued/in-flight lines under the new config, and pronoun-gender fidelity repairs ASR `tā` (他/她) errors so women are not translated as "him".
- **Floating Movie Glass Overlay**: Translucent frosted glass synced live with `Sea` / `Dune` / `Mineral` rooms and `Day` / `Dusk` mode, click-through lock, `Swap Order`, custom colors, geometry persistence, `Reset Position`, and global Windows hotkeys (`Ctrl+Alt+P/L/H/M/C`).
- **Per-Session Speaker Separation (`crates/engine-diarize`)**: Runs bundled `WeSpeaker ResNet34-LM` (`onnxruntime.dll` DirectML 1.24.4, ~15 ms steady-state on GPU with VRAM-aware CPU fallback) in parallel with ASR on finalized **Them**-channel utterances ≥1.5s (overlap detection uses a two-window divergence check on segments >4.5s). Clusters are strictly **per-session** (in-memory only in Privacy Mode; voiceprint prototypes are deleted when a session ends by default unless retention is explicitly opted in, never raw audio), reset on every new session, and require zero character naming. Click any `Speaker N` badge in **Live** to **Merge** split clusters or set an optional session-only **Pronoun hint (`Auto / Female / Male`)**; the **Movie Glass Overlay** shows a subtle color bar + label per speaker and the **OBS Browser Source** shows a colored side bar.
- **Session History (`Settings → Sessions`)**: Unified history tab inside Settings with FTS5 full-text search across sessions, inline rename, cascade delete (locked while active), empty-session pruning, `Clear Voice Data` (>30d or per session), speaker chips with filtering/merge/pronoun hints, and multi-format export (`SRT`, `VTT`, `ASS`, `JSONL`, `TXT`, `MD` with optional `?speakers=1` labels).
- **Session Tools**: Live search, Favorites (`★`), **AI Summary**, **Export**, automatic transcript bundle save on stop, **OBS Browser Source (SSE)**, **LAN SVG QR Companion**, and **AnkiConnect v6**.

---

## 🏗 Architecture

```mermaid
flowchart TB
    subgraph UI["Layer 1: Tauri v2 + SolidJS + Authentic Sea Glass UI"]
        MAIN["Focused Studio Window\n(Live · Compute & Models + Download Manager · 8-Tab Settings incl. Sessions & About)"]
        PICKER["Hex-Style 21-Model Picker (Portal)\n(3-Col Compare · All 21 Models · Add model file... · Integrity)"]
        OVL["Movie Glass Overlay\n(Draggable · Click-Through · Speaker Color Bar · BiDi RTL)"]
        WEB["OBS Browser Source (SSE) & LAN Mobile QR Companion"]
    end

    subgraph RUST["Layer 2: Native Rust Engine Daemon (Zero Python Runtime!)"]
        AUD["engine-audio (cpal WASAPI)\nLoopback + Mic · 16kHz Resampler · Adaptive VAD · Peak Meter"]
        DIA["engine-diarize (bundled WeSpeaker ResNet34-LM)\nDirectML GPU / CPU · Per-Session Multi-Prototype Clustering"]
        ASR["engine-transcribe (transcribe.cpp v0.6.0, Vulkan -> CPU)\n21 Pinned GGUFs · Bundled Silero VAD v6.2 · SHA-256 Downloader"]
        CORE["engine-core\nLocalAgreement-2 · Consensus Lock · Hallucination Filter · Redactor"]
        PROV["engine-providers (models.dev v2 catalog)\n341 Providers · 11,957 Models · Multi-Account DPAPI Vault v2 · OAuth PKCE/Device · Budgets"]
        WIN["engine-native-win (Pure WinRT / COM / Win32)\nCoreAudio Per-App Sessions · Movie Hotkeys · DPAPI · Win32 Dialogs"]
        DB["engine-storage\nSQLite WAL + FTS5 BM25 · Per-Session Speakers · Usage/Cost Ledger · MCP stdio"]
    end

    subgraph MESH["Layer 3: Translation Backends"]
        T1["Local LLM\nBundled llama-server (Vulkan/CPU) · Headless LM Studio (lms) · Ollama"]
        T2["Cloud APIs (models.dev catalog)\n341 Providers · OAuth / API Keys · Automatic Fallback"]
    end

    UI <-->|"HTTP / SSE / Tauri IPC"| RUST
    RUST <-->|"Local HTTP SSE Streaming"| T1
    RUST <-->|"HTTPS (Clean Headers + SSRF Guard + Fallback)"| T2
```

**Cloud Provider Engine (`crates/engine-providers`)**: embeds the **models.dev v2 catalog** (**341 providers**, **11,957 models**, **15,253 API endpoints**, **334 validated monochrome SVG logos**) plus a voice overlay; **Privacy-Mode-safe background auto-sync** (`ETag`/`304 Not Modified` every 6 hours + live `GET /models` merge for connected providers, flagging removed/deprecated/`404` models as `Unavailable`); unified Browse & Manage models modal; multi-account **DPAPI Vault v2** (lossless v1 migration, 429/402 cooldown rotation); OAuth 2.0 presets (OpenRouter PKCE, ChatGPT browser/device, GitHub Copilot, GitLab, xAI, Poe, DigitalOcean); multi-protocol request/SSE handling; SSRF-guarded custom OpenAI/Anthropic-compatible endpoints; usage-cost ledger with session/daily budget caps and Privacy Mode.

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the complete crate map, REST/SSE API contract, SQLite FTS5 schema, and security model.

---

## 🚀 Quick Start

### Download (Windows 10/11, recommended)

1. Download the latest **`SeaVoice-vX.Y.Z-win64.zip`** from [GitHub Releases](https://github.com/danielsolo707/SeaVoice/releases/latest).
2. Unzip it anywhere and double-click **`SeaVoice.exe`** (or `Launch-SeaVoice.bat`). No installer, no Python, no build tools.
3. Pick your languages in **Live** and click **Start Listening**. Speech models download inside the app on first use.

> Windows SmartScreen may warn because the portable build is not code-signed yet: choose **More info → Run anyway** if you downloaded it from this repository's Releases page. Verify archive integrity with `SHA256SUMS.txt`; see [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md) for our SignPath Foundation signing scope, privacy policy, and verification commands.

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

**Release build (Vulkan + pre-bundled runtimes):**

```powershell
$env:VULKAN_SDK = "C:\VulkanSDK\1.4.370.0"
$env:Path = "$env:VULKAN_SDK\Bin;$env:Path"
$env:LIB = "$env:VULKAN_SDK\Lib;$env:LIB"

bun run build:ui
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/fetch-bundled-runtimes.ps1
cargo build --release -p seavoice-cli -p seavoice-desktop --features vulkan
powershell -NoProfile -ExecutionPolicy Bypass -File scripts/package-release.ps1 -Backend vulkan -SkipFetchRuntimes
```

This produces `dist-release\SeaVoice-vX.Y.Z-win64.zip` (`~79 MB`) containing `SeaVoice.exe`, `seavoice-cli.exe`, VC++ x64 runtime DLLs, and `runtime/` (`llama-server`, `Silero VAD v6.2`, `onnxruntime.dll` DirectML/CPU, and `speaker-embed.onnx`), plus `SHA256SUMS.txt` with relative-path SHA-256 hashes. Pass `-SignThumbprint <sha1>` when packaging with an Authenticode code-signing certificate.

### Bundled Runtimes & Vulkan GPU Fallback

Official portable releases are compiled with `--features vulkan` (shaders from `.cargo/config.toml` are embedded inside `SeaVoice.exe` and `seavoice-cli.exe`), so **end users never need to install the LunarG Vulkan SDK or download any runtime prerequisites inside the app**:

- **ASR (`transcribe.cpp`):** `Auto` tries **Vulkan GPU** first (using the OS GPU driver's `vulkan-1.dll`) and explicitly retries on **CPU** if initialization fails.
- **Built-in LLM (`llama-server` `b13710`):** Bundled under `runtime/llama-server/` with both `ggml-vulkan.dll` and all `ggml-cpu-*.dll` SIMD variants; tries GPU offload (`-ngl 99`) and retries once with `-ngl 0` (CPU) if startup fails.
- **Silero VAD v6.2 (`1.2 MB`):** Bundled under `runtime/models/` and executed on CPU.
- **Speaker Diarizer (`WeSpeaker ResNet34-LM`):** Bundled under `runtime/diarize/` (`onnxruntime.dll` 1.24.4 DirectML/CPU + `speaker-embed.onnx`); VRAM-aware `Auto` uses DirectML GPU when free VRAM `>= 1.5 GB` and no local LLM is occupying the GPU, otherwise runs on CPU.

Manage device mode (`Auto (GPU → CPU)` / `GPU` / `CPU`), diarization toggle/sensitivity, and **Verify Runtime** exclusively under **Settings → Local AI (`Runtime & Hardware`)**.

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

SeaVoice ships a **strictly read-only Model Context Protocol (MCP) server** (`crates/engine-mcp`, `#![forbid(unsafe_code)]`, MCP `2025-11-25` with backward negotiation to `2024-11-05`) featuring **10 fully annotated read-only tools** (`readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`, `openWorldHint: false`, `outputSchema` + `structuredContent`), **8 resources/templates**, **5 prompt-injection-guarded prompts**, SQLite `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON`, zero Vault/DPAPI access, secret redaction, and an opt-in localhost-only **Streamable HTTP (`/mcp`)** mode.

```powershell
# Portable release binary is `seavoice-cli.exe` (source build produces `seavoice.exe`)
seavoice serve --addr 127.0.0.1:8787              # Headless daemon + OBS Source + REST/SSE API
seavoice serve --addr 127.0.0.1:8787 --enable-http-mcp  # Enable opt-in localhost Streamable HTTP /mcp
seavoice serve --addr 0.0.0.0:8787 --allow-lan    # Enable LAN Mobile QR Companion (/mcp stays localhost-only)
seavoice mcp                                      # Strict read-only stdio MCP server
seavoice mcp --self-check                         # Run MCP protocol, annotation & schema compliance self-check
seavoice search "keyword"                         # BM25 FTS5 full-text search
seavoice catalog providers --modality chat        # Browse embedded models.dev v2 catalog
seavoice auth list                                # List DPAPI Vault v2 accounts (redacted hints only)
seavoice usage --range today                      # Cloud token, audio & estimated USD usage summary
```

**Claude Desktop / Cursor / Antigravity config** (or 1-click copy inside **Settings → System & Integrations → AI Agent MCP Server**):

```json
{
  "mcpServers": {
    "seavoice": {
      "command": "C:\\Path\\To\\SeaVoice\\seavoice-cli.exe",
      "args": ["mcp"]
    }
  }
}
```

See [docs/MCP.md](docs/MCP.md) for the complete tools/resources/prompts reference, [server.json](server.json) for the MCP Registry manifest, and [SECURITY.md](SECURITY.md) for the security & disclosure policy.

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
