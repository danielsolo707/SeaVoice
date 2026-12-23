<div align="center">

<img src="docs/images/seavoice-icon.png" alt="SeaVoice Icon" width="112" height="112" />

# SeaVoice

### Real-Time Translation · Global Hold-to-Speak Dictation · Dual-Channel Meetings · Screen & Game OCR · Video Dubbing & Visual Lip-Sync Studio

**A 17 MB native Windows desktop studio built with Rust, Tauri v2, SolidJS, authentic [Sea Glass UI](https://github.com/danielsolo707/sea-glass-ui), and a unified 3-Tier Compute Mesh (100% Local · 35+ Cloud APIs · 1-Click Cloud GPU).**

[![License: MIT](https://img.shields.io/badge/License-MIT-45c9c1.svg?style=flat-square)](LICENSE)
[![Rust](https://img.shields.io/badge/Engine-Rust%20%2B%20Tauri%20v2-e5845e.svg?style=flat-square)](crates/)
[![UI: Sea Glass](https://img.shields.io/badge/Design-Sea%20Glass%20UI%20(36%2F36%20WCAG%20AA)-76d7c4.svg?style=flat-square)](https://github.com/danielsolo707/sea-glass-ui)
[![Platform: Windows 11](https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-4b7ec4.svg?style=flat-square)](#quick-start)
[![Idle RAM](https://img.shields.io/badge/Daemon%20Idle%20RAM-12.3%20MB-2ea87e.svg?style=flat-square)](#measured-benchmarks)
[![WinRT OCR](https://img.shields.io/badge/Native%20WinRT%20OCR-39%20ms-9b72cf.svg?style=flat-square)](#measured-benchmarks)

[Highlights](#-why-seavoice) · [Screenshots](#-visual-tour) · [3-Tier Compute](#-3-tier-compute-mesh) · [Benchmarks](#-measured-benchmarks) · [Architecture](#-architecture) · [Quick Start](#-quick-start) · [MCP & CLI](#-built-in-mcp-server--cli)

</div>

---

<p align="center">
  <img src="docs/images/hero-live-day.png" alt="SeaVoice Live Subtitles Workspace in Sea Room Day Mode" width="100%" />
</p>

<p align="center">
  <img src="docs/images/live-persian-dusk.png" alt="SeaVoice in Native Persian RTL and Sea Glass Dusk Mode" width="100%" />
  <em>Native Persian (فارسی) RTL + BiDi rendering in authentic Sea Glass Dusk mode — luminous frosted pastel surfaces over a warm twilight room with 36/36 WCAG AA contrast.</em>
</p>

---

## ✨ Why SeaVoice?

Most voice, translation, and video dubbing tools split your workflow across five heavy Electron/Python apps—each eating 400 MB of RAM, locking you into one cloud vendor, or forcing you to copy-paste Jupyter notebook URLs.

**SeaVoice unifies all 6 voice & media workflows into a single 17.4 MB native executable** with a calm, tactile **Sea Glass** interface and **zero `powershell.exe` overhead** (pure native Rust WinRT, COM CoreAudio, Win32 GDI, DPAPI, and Job Objects):

| Capability | SeaVoice (`v0.1.0`) | Typical Electron / Python Tools |
|---|---|---|
| **Desktop Binary Size** | **17.44 MB** (`10.80 MB` portable zip) | 180 – 450 MB |
| **Engine Idle RAM** | **12.27 MB** (Rust Axum + SQLite WAL) | 250 – 600 MB |
| **Screen OCR Latency** | **39 ms** end-to-end (Native WinRT in RAM · 0 VRAM) | 300 – 1,500 ms |
| **System Audio Ducking** | **11 ms** (Native Rust COM `ISimpleAudioVolume`) | Missing or external scripts |
| **Compute Flexibility** | **3-Tier Mix-and-Match** (Local · 35+ APIs · Cloud GPU) | Locked to 1 backend |
| **Right-to-Left (Persian/Arabic)** | **First-class native RTL + BiDi** (`Vazirmatn` + `dir="auto"`) | Broken punctuation / LTR only |

---

## 🎯 Six Unified Workspaces

### 1. Live Subtitles & Real-Time Voice Dubbing
- **WASAPI Loopback (`cpal`)** system audio capture with **Adaptive VAD (`3–8s` Auto / Fixed)** and live RMS/Peak level metering.
- **Streaming `LocalAgreement-2`** (`HypothesisBuffer` supporting English, CJK, and Persian) eliminates subtitle flicker while speakers are mid-sentence.
- **Floating Transparent Sea Glass Overlay**: draggable, click-through (`WS_EX_TRANSPARENT`), live synced with room themes (`sea` / `dune` / `mineral`), `Day` / `Dusk`, font size, and long-text layouts (`wrap` / `ellipsis` / `shrink` / `rollup`).
- **OBS Studio Browser Source & LAN Mobile Companion**: built-in HTTP/SSE transparent RTL page with DNS-rebinding Host Guard + instant **1 ms SVG QR Code** for phones/tablets on Wi-Fi.
- **Live Voice Dubbing + CoreAudio Audio Ducking**: lowers background apps via native COM `ISimpleAudioVolume` while speaking translated lines (OpenAI TTS, ElevenLabs, or zero-latency WinRT Speech Synthesis).
- **1-Click AnkiConnect v6**: push any bilingual subtitle directly into your Anki flashcard deck.

### 2. Global Hold-to-Speak Dictation (`Dictate`)
- **Hold `Ctrl+Alt+Space`** (or **Hold Middle Mouse Button**, or **Tap Toggle**) from *any* Windows application—speak Persian or any language, release, and SeaVoice transcribes, translates, and pastes directly at your cursor via Win32 `SendInput (Ctrl+V)`.
- **App-Aware Output Rules**: inspects the real foreground window (`GetForegroundWindow` + `QueryFullProcessImageNameW`) and automatically adapts tone & target language (e.g., `Code.exe` → Technical English, `Discord.exe` → Casual Chat, `Zoom` → Dual-Channel Meetings).
- **Live ASR Vocabulary Injection**: custom names, brand terms, and technical jargon feed into both ASR decoder prompts and translator glossaries.

### 3. Dual-Channel Meetings Studio (`You / Them`) & Built-in MCP Server
- Separate microphone (`You`) and system audio (`Them`) capture with **Mic Echo Guard** to drop speaker bleed.
- Persistent **SQLite WAL + FTS5 BM25** full-text search across Persian and English transcripts.
- **AI Chapters & Action Items Summarizer** (OpenCode provider or instant offline extractive chapterizer) + **SRT** and **Markdown** export.
- **Zero-Cloud Read-Only MCP Server (`seavoice mcp`)**: connect Claude Desktop, Cursor, or Antigravity directly to your local meeting history over `stdio`.

### 4. Real-Time Screen & Game OCR Translator (`Screen OCR`)
- **Native Win32 Fullscreen Drag-to-Select Region Picker**: draw a rectangle over any game, manga, visual novel, or app (`Esc` to cancel).
- **Three OCR / Vision Engines**:
  - **Windows Native WinRT OCR**: pure in-process Rust (`39 ms` E2E, `0 VRAM`, zero downloads).
  - **RapidOCR ONNX**: stylized game, anime, and manga typography via the GPU Worker.
  - **Vision LLM (VLM) & Multimodal Context**: sends cropped PNG screenshots directly to OpenAI / Gemini / OpenRouter / Claude Vision.
- **Continuous Diff-Throttled Live Loop**: SHA-256 `OcrFrameGate` skips static frames and pushes only changed screen text directly to the Floating Glass Overlay and OBS.

### 5. Video Dubbing & Stage-3 Visual Lip-Sync Studio (`Dubbing & Lip-Sync`)
- **Native Explorer File Picker, Drag-and-Drop, or YouTube/Media URL (`yt-dlp`)** + real **`ffprobe`** inspection.
- **Auto-Transcribe & Acoustic Diarization**: extracts 16kHz audio, runs `faster-whisper` CUDA timestamping, and clusters speakers acoustically.
- **HTDemucs Separation**: keeps background music and ambience (`Keep music & ambience`) separate from dubbed vocals.
- **3-Pass Translation (`Translate → Reflect → Lip-Fit Rewrite`)** with **Smart Fit Timing Guard (`≤ 1.5×` pitch-preserving `atempo`)**.
- **Interactive Studio `<video>` Player** (true **HTTP `206 Partial Content` Range streaming** for instant scrubbing on multi-GB files), clickable cue timeline, **Cast Panel**, per-line `3–15s` reference slicing, **Multi-Take inline `<audio>` playback**, **60s Golden A/B Preview**, and **ISO 639-2 multi-track MP4 + Clean Vocal WAV** export.
- **Stage-3 Visual Lip-Sync**:
  - **FaceFusion (`edtalk_256`)** for fast previews
  - **MuseTalk 1.5 (Realtime 25fps · MIT)** for local 8GB VRAM production with `bbox_shift` control
  - **LatentSync 1.6 (512×512)** routed automatically to Tier-3 Cloud GPU (`≥ 18GB VRAM`)
  - **OpenCV Frontal-Face Shot-by-Shot Router** (skips B-roll & profiles) + final FFmpeg remux replacing raw lip-sync audio with **Clean Vocal WAV + Demucs Ambience**.

### 6. 3-Tier Compute & Model Hub (`Compute & Models`)
- Mix any tier per stage—e.g. *Local RTX 4070 CUDA ASR + DeepSeek Cloud Translation + Tier-3 Cloud GPU LatentSync 1.6*—all inside one unified hub.

---

## 📸 Visual Tour

<table>
  <tr>
    <td width="50%">
      <img src="docs/images/dubbing-studio.png" alt="Video Dubbing and Visual Lip-Sync Studio in Dune Room" />
      <p align="center"><strong>Dubbing & Lip-Sync Studio (Dune Room)</strong><br/>Video player, clickable cue timeline, Cast Panel, multi-take editor & Stage-3 MuseTalk / LatentSync.</p>
    </td>
    <td width="50%">
      <img src="docs/images/compute-hub-local.png" alt="Tier 1 Local 6-Category Model Hub" />
      <p align="center"><strong>Tier 1 · 6-Category Local Model Hub (Sea Room)</strong><br/>Hardware VRAM probe, SHA-256 resumable downloads, license badges & 1-click runtime installer.</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/images/compute-hub-cloud-api.png" alt="Tier 2 OpenCode 35+ Cloud Providers in Mineral Room" />
      <p align="center"><strong>Tier 2 · 35+ OpenCode Cloud Providers (Mineral Room)</strong><br/>Text, ASR, TTS & Vision APIs with Windows DPAPI encrypted vault & live <code>models.dev</code> sync.</p>
    </td>
    <td width="50%">
      <img src="docs/images/compute-hub-cloud-gpu.png" alt="Tier 3 One-Click Cloud GPU Bridge in Dusk Mode" />
      <p align="center"><strong>Tier 3 · 1-Click Cloud GPU Bridge (Dusk Mode)</strong><br/>Google Colab WebSocket handshake, Modal/RunPod serverless, BYO GPU node, budget cap & auto-idle.</p>
    </td>
  </tr>
  <tr>
    <td width="50%">
      <img src="docs/images/dictate-workspace.png" alt="Global Hold-to-Speak Dictation and App-Aware Rules" />
      <p align="center"><strong>Global Hold-to-Speak Dictation (Dune Room)</strong><br/>Real-time foreground window detection, App-Aware presets & ASR vocabulary injection.</p>
    </td>
    <td width="50%">
      <img src="docs/images/meetings-mcp.png" alt="Dual-Channel Meetings Studio and Built-in MCP Server" />
      <p align="center"><strong>Meetings Studio & Built-in MCP Server (Mineral Room)</strong><br/>Dual-channel capture, BM25 FTS5 search, AI chapters & zero-cloud stdio MCP for AI agents.</p>
    </td>
  </tr>
</table>

<p align="center">
  <img src="docs/images/screen-ocr.png" alt="Screen and Game OCR Translator in Dusk Mode" width="88%" />
  <br/>
  <em><strong>Screen &amp; Game OCR Translator</strong> — native Win32 drag-select picker, 39 ms WinRT OCR, RapidOCR ONNX, and Vision LLM loop straight to the Floating Glass Overlay.</em>
</p>

---

## 🌐 3-Tier Compute Mesh

| Tier | What Runs Here | Key Highlights |
|---|---|---|
| **Tier 1 · 100% Local** | `faster-whisper` CUDA · `SenseVoice` · `Silero VAD v6 ONNX` · `llama-server` GGUF (`Hy-MT3`, `GalTransl`) · `HTDemucs` · `OmniVoice` / `Qwen3-TTS` / `CosyVoice 3` · `MuseTalk 1.5` · `WinRT OCR` · `RapidOCR ONNX` | Hardware VRAM/CUDA/Vulkan probe, automatic quant picker (`Q4_K_M / Q8_0 / BF16`), resumable SHA-256 downloads with SSE progress & cancel, **Win32 Kill-on-Close Job Objects** (zero orphan processes), and explicit license badges (`MIT`/`Apache-2.0` vs `CC-BY-NC`). |
| **Tier 2 · OpenCode Cloud APIs** | **35+ Cloud Providers** across Text, Transcription, Speech & Vision (OpenAI GPT-5 family, Anthropic Claude, Google Gemini, DeepSeek, Groq, OpenRouter, xAI, Deepgram, AssemblyAI, ElevenLabs, Cartesia, Alibaba Qwen, Mistral, Fireworks, Together, Cerebras, Azure, Bedrock, Custom Compatible) | Adapted from MIT `@opencode/ai` + live `models.dev` catalog. Keys encrypted at rest via **Windows DPAPI (`CryptProtectData`)**, automatic GPT-5 request shaping, clean `SeaVoice/0.1` headers (`X-Stainless-*` stripped), secret redaction, and automatic fallback routing. |
| **Tier 3 · 1-Click Cloud GPU** | Same stateless `workers/gpu-worker` running on **Google Colab (T4/L4/A100)**, **Modal Serverless**, **RunPod**, or **Your Own GPU Node (LAN / Tailscale / Cloudflared)** | Built-in **WebSocket Handshake (`ws://127.0.0.1:8787/api/cloud/ws`)**, 1-click Colab bootstrap cell generator, live remote GPU VRAM telemetry, session budget cap, and automatic idle shutdown watchdog. |

---

## ⚡ Measured Benchmarks

Measured live on **Windows 11 · NVIDIA GeForce RTX 4070 Laptop GPU (8 GB VRAM)** using [`scripts/benchmark-seavoice.ps1`](scripts/benchmark-seavoice.ps1) against the optimized Release build (`LTO + strip`):

| Metric | Measured Result | Target |
|---|---|---|
| **Desktop Release Binary (`SeaVoice.exe`)** | **17.44 MB** (`10.80 MB` compressed zip) | `< 30 MB` |
| **CLI / Daemon Release Binary (`seavoice.exe`)** | **10.74 MB** | `< 15 MB` |
| **Engine Daemon Idle Working Set** | **12.27 MB RAM** | `< 90 MB` |
| **`/api/health` Latency** | **0 ms** | `< 5 ms` |
| **`/api/qr` Live SVG Generation** | **1 ms** | `< 20 ms` |
| **CoreAudio System Ducking (Native COM)** | **11 ms** | `< 30 ms` |
| **Win32 GDI + Native WinRT OCR (End-to-End)** | **39 ms** *(0 VRAM, 0 temp files)* | `< 50 ms` |
| **WinRT In-RAM Speech Synthesis** | **140 ms** | `< 250 ms` |
| **Automated Test Suites** | **36/36 passed** (`21` Rust · `10` TS/Bun · `5` Python CUDA/FFmpeg/ONNX) | 100% pass |
| **Sea Glass UI Compliance Audit** | **10/10 passed** (`0` hardcoded hex colors in app CSS) | 100% pass |

---

## 🏗 Architecture

```mermaid
flowchart TB
    subgraph UI["Layer 1: Tauri v2 + SolidJS + Authentic Sea Glass UI"]
        MAIN["Main Studio Window\n(Live · Dictate · Meetings · OCR · Dubbing · Compute Hub)"]
        OVL["Floating Glass Overlay\n(Draggable · Click-Through · Day/Dusk Sync · BiDi RTL)"]
        TRAY["Native Windows System Tray + Single-Instance Guard"]
        WEB["OBS Browser Source (SSE) & LAN Mobile QR Companion"]
    end

    subgraph RUST["Layer 2: Native Rust Engine Daemon (Zero PowerShell · 12 MB Idle RAM)"]
        AUD["engine-audio (cpal WASAPI)\nLoopback + Mic · 16kHz Resampler · Streaming Partials"]
        CORE["engine-core\nLocalAgreement-2 · Adaptive VAD · Echo Guard · Redactor"]
        WIN["engine-native-win (Pure WinRT / COM / Win32)\n39ms WinRT OCR · 11ms CoreAudio Ducking · Hold-to-Speak · DPAPI Vault"]
        DB["engine-storage\nSQLite WAL + FTS5 BM25 · Chapters · SRT/MD Export"]
        SUP["engine-local-models + worker_supervisor\nResumable SHA-256 Downloads · Win32 Job Objects · HTTP 206 Media · MCP stdio"]
    end

    subgraph MESH["Layer 3: Unified 3-Tier Compute Mesh"]
        T1["Tier 1: Local CUDA/Vulkan\nfaster-whisper · Silero VAD v6 ONNX · RapidOCR ONNX\nllama-server GGUF · HTDemucs · MuseTalk 1.5 · Voice Cloning"]
        T2["Tier 2: OpenCode Cloud APIs\n35+ Providers (Text / ASR / TTS / Vision)\nmodels.dev Catalog + DPAPI Vault + Fallback"]
        T3["Tier 3: 1-Click Cloud GPU\nColab WebSocket Handshake · Modal · RunPod · BYO Node\nLatentSync 1.6 (512×512) · Budget Cap · Auto-Idle"]
    end

    UI <-->|"HTTP / SSE / WebSocket / Tauri IPC"| RUST
    RUST <-->|"Win32 Job-Object + Local HTTP"| T1
    RUST <-->|"HTTPS (Clean Headers + Fallback)"| T2
    RUST <-->|"Authenticated Bearer + WS Bridge"| T3
```

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the complete crate map, 35+ REST/SSE/WS endpoints, SQLite FTS5 schema, and security model.

---

## 🚀 Quick Start

### Option A — Portable Windows x64 Release (Fastest)
1. Download `SeaVoice-v0.1.0-win64.zip` from [GitHub Releases](https://github.com/danielsolo707/SeaVoice/releases) and extract it.
2. Double-click **`SeaVoice.exe`** (starts the Sea Glass desktop app, System Tray icon, Floating Overlay, and embedded Rust daemon automatically on `http://127.0.0.1:8787`).
3. Open **Compute & Models** to either:
   - Click **Start Local GPU Worker** for local CUDA inference, **or**
   - Connect any of the **35+ Cloud Providers** (stored encrypted in your local Windows DPAPI Vault), **or**
   - Connect a **Tier-3 Cloud GPU** via 1-Click Colab / Modal / RunPod.

### Option B — Build from Source (Windows 10/11)

**Prerequisites:** [Rust](https://rustup.rs/) (`1.85+` MSVC), [Bun](https://bun.sh/) (`1.2+`), [FFmpeg](https://ffmpeg.org/) on `PATH`, and optionally [uv](https://docs.astral.sh/uv/) / Python 3.12 for the CUDA GPU Worker.

```powershell
git clone https://github.com/danielsolo707/SeaVoice.git
cd SeaVoice

# 1. Install TypeScript workspace dependencies & build production Sea Glass UI
bun install
bun run build:ui

# 2. Build optimized native Release binaries (LTO + symbol stripping)
cargo build --release -p seavoice-cli -p seavoice-desktop

# 3. Package the portable Windows distribution zip (optional)
.\scripts\package-release.ps1 -Version "0.1.0"

# 4. Launch SeaVoice Desktop!
.\target\release\seavoice-desktop.exe
```

### Setting up the Optional Local CUDA / Neural GPU Worker
Required only if you want local `faster-whisper`, `HTDemucs`, `RapidOCR ONNX`, `Silero VAD v6 ONNX`, `OpenCV` shot routing, or `MuseTalk 1.5`:

```powershell
cd workers\gpu-worker
uv venv .venv --python 3.12
uv pip install --python .venv\Scripts\python.exe torch torchaudio faster-whisper demucs opencv-python-headless rapidocr-onnxruntime edge-tts soundfile scipy
```
SeaVoice's Rust daemon automatically discovers `workers/gpu-worker/.venv` and supervises it inside a **Win32 Kill-on-Close Job Object** whenever you click **Start Local GPU Worker**.

---

## 🤖 Built-in MCP Server & CLI

SeaVoice ships with a standalone CLI (`seavoice.exe`) and a **read-only local Model Context Protocol (`stdio`) server** so AI coding assistants can search and read your bilingual meeting transcripts with zero cloud sync:

```json
{
  "mcpServers": {
    "seavoice": {
      "command": "seavoice",
      "args": ["mcp"]
    }
  }
}
```

**Available CLI commands:**
```powershell
seavoice serve --addr 127.0.0.1:8787        # Run headless daemon + OBS Browser Source + REST/SSE API
seavoice serve --addr 0.0.0.0:8787 --allow-lan  # Enable LAN Mobile QR Companion
seavoice mcp                                # Start read-only stdio MCP server
seavoice history --limit 20                 # List recorded sessions
seavoice history --session 1 --format srt   # Export session #1 as SRT or Markdown
seavoice search "MuseTalk"                  # BM25 FTS5 search across original & translated transcripts
seavoice models                             # Inspect installed local models manifest
```

---

## 🌊 Authentic Sea Glass UI

SeaVoice consumes [`danielsolo707/sea-glass-ui`](https://github.com/danielsolo707/sea-glass-ui) directly—never flattening or faking the material:
- Genuine 8-layer optical glass surfaces (`.sg` + 12 pigment slots) with single cursor-tracked light source (`--sg-sx` / `--sg-sy`) and caustic pointer ripples.
- All **3 curated rooms** (`Sea`, `Dune`, `Mineral`) plus **Dusk** twilight mode (where the room darkens to `#171512` while glass surfaces remain frosted pastel with dark pigment ink, guaranteeing **36/36 WCAG AA ≥ 4.5:1** contrast).
- Opt-in synthesized **Web Audio Foley** (defaults to OFF) and full `prefers-reduced-motion` support.
- Verified automatically by [`scripts/audit-seaglass.mjs`](scripts/audit-seaglass.mjs) (`10/10` checks passing, zero hardcoded hex colors in app CSS).

---

## 🧪 Verification & Quality Gates

```powershell
# TypeScript typecheck & provider/catalog/cloud-bridge tests
bun run typecheck
bun test packages/

# Automated Sea Glass UI compliance audit
node scripts/audit-seaglass.mjs

# Rust workspace unit & E2E tests (WAV, mock HTTP ASR, SHA-256 download, DPAPI, FTS5, MCP, Win32 GDI/PNG)
cargo test --workspace --exclude seavoice-desktop

# Python CUDA / FFmpeg / Silero VAD v6 ONNX / RapidOCR / OpenCV E2E tests
$env:PYTHONPATH = "$PWD\workers\gpu-worker"
.\workers\gpu-worker\.venv\Scripts\python.exe -m pytest -v workers/gpu-worker/tests/test_worker_pipelines.py

# Live Release performance benchmark
.\scripts\benchmark-seavoice.ps1
```

---

## 🙏 Open-Source Acknowledgments & License Hygiene

SeaVoice is proudly licensed under the **MIT License** ([LICENSE](LICENSE)). We draw inspiration from and integrate cleanly with MIT / Apache-2.0 open-source work:

- [**sea-glass-ui**](https://github.com/danielsolo707/sea-glass-ui) (MIT) — Optical frosted glass design system, rooms, Dusk mode & Web Audio Foley.
- [**OpenCode**](https://github.com/anomalyco/opencode) & [**models.dev**](https://github.com/anomalyco/models.dev) (MIT) — 35+ multi-provider AI architecture and live model catalog.
- [**Hex**](https://github.com/anomalyco/hex) & [**Handy**](https://github.com/cjpais/Handy) (MIT) — Inspiration for Hold-to-Speak dictation, dual-channel meetings, BM25 FTS5, MCP stdio, and Tauri v2 desktop architecture.
- [**MuseTalk**](https://github.com/TMElyralab/MuseTalk) (MIT) · [**LatentSync**](https://github.com/bytedance/LatentSync) (Apache-2.0) · [**VideoLingo**](https://github.com/Huanshere/VideoLingo) (Apache-2.0) · [**Translumo**](https://github.com/ramjke/Translumo) (Apache-2.0) · [**colab-mcp**](https://github.com/googlecolab/colab-mcp) (Apache-2.0).
- [**CosyVoice**](https://github.com/FunAudioLLM/CosyVoice) · [**Qwen3-TTS / Qwen3-ASR**](https://github.com/QwenLM/Qwen3-TTS) · [**OmniVoice**](https://github.com/k2-fsa/OmniVoice) *(note: optional OmniVoice/F5-TTS model weights carry CC-BY-NC non-commercial licenses and are clearly badged inside Compute Hub)*.

---

<div align="center">
  Made with craftsmanship by <a href="https://github.com/danielsolo707">Daniel (danielsolo707)</a>
</div>
