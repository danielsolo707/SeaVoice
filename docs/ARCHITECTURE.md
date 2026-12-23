# SeaVoice Architecture Reference

This document details SeaVoice's focused Live Translate architecture, pure-Rust `transcribe.cpp` speech engine, HTTP/SSE API contract, storage schema, and Windows native primitives.

## 1. Monorepo Layout

```text
SeaVoice/
├── .cargo/config.toml              # Release TRANSCRIBE_CMAKE_ARGS + Vulkan shader subset
├── apps/
│   ├── desktop/                    # Tauri v2 desktop shell + SolidJS/Vite Sea Glass frontend
│   │   ├── src/
│   │   │   ├── App.tsx             # Topbar (Live / Compute & Models / Status / Settings) + StartupSplash
│   │   │   ├── overlay.tsx         # Draggable click-through Movie Glass Overlay
│   │   │   ├── lib/daemon.ts       # Typed REST/SSE/Tauri IPC client
│   │   │   ├── i18n/index.ts       # EN / FA (RTL) / ZH localization catalog
│   │   │   ├── components/         # SettingsModal, SpeechModelPickerModal, LocalProvidersPanel, StartupSplash
│   │   │   └── workspaces/         # LiveWorkspace, ComputeHubWorkspace
│   │   └── src-tauri/              # Tauri v2 Rust host (System Tray, Global Movie Hotkeys, Single-Instance)
│   └── cli/                        # Unified CLI (`seavoice serve|mcp|history|search|models`)
├── crates/
│   ├── engine-core/                # Pure Rust: LocalAgreement-2, Consensus Lock, Hallucination Filter, Redactor
│   ├── engine-audio/               # WASAPI loopback/mic capture (`cpal`), 16kHz resampler, adaptive VAD, dBFS/Peak
│   ├── engine-transcribe/          # Pure Rust transcribe.cpp v0.6.0 + Silero VAD v6.2 + 21 Hex GGUFs + SHA-256 downloader
│   ├── engine-storage/             # SQLite WAL + FTS5 BM25, SRT/VTT/JSONL/TXT exporters
│   ├── engine-local-models/        # Shared download progress event & catalog structs
│   ├── engine-native-win/          # Pure WinRT/COM/Win32: CoreAudio per-app sessions, DPAPI vault, GGUF picker, hotkeys
│   └── engine-daemon/              # Axum HTTP/SSE daemon, streaming pipeline, Vulkan SDK installer, OBS Source, MCP stdio
├── packages/
│   ├── protocol/                   # Shared Zod & TypeScript schemas
│   ├── ai/                         # Ported MIT OpenCode 35+ cloud provider engine
│   ├── catalog/                    # Offline translator catalog + live models.dev sync
│   ├── cloud-bridge/               # Optional cloud worker helpers
│   └── sea-glass-kit/              # Official sea-glass.css, sea-glass-components.css, Dusk & RTL kit
└── scripts/
    ├── audit-seaglass.mjs          # Automated Sea Glass compliance contract audit
    ├── benchmark-seavoice.ps1      # Live Release cold launch, idle RAM & API benchmark
    └── package-release.ps1         # Portable Windows x64 release bundler
```

## 2. Engine Daemon HTTP / SSE API (`127.0.0.1:8787`)

All routes enforce `host_allowed()` DNS-rebinding protection (localhost-only by default; private RFC1918 LAN allowed only with `--allow-lan`).

| Method & Path | Purpose |
|---|---|
| `GET /` | Transparent RTL-ready OBS Browser Source & LAN Mobile Companion page |
| `GET /api/health` | Daemon health & version |
| `GET /api/hardware` | GPU (`nvidia-smi`), Vulkan DLL, VRAM & LAN IP probe |
| `GET /api/system/prereqs` | Vulkan SDK (`glslc.exe`) + `vulkan` build feature + `winget` + installer readiness check |
| `POST /api/system/install-vulkan` | `download` (LunarG official `.exe` + PE `MZ` check), `launch`, `winget`, or `open_url` |
| `GET /api/system/memory` | Single-process daemon RSS & GPU VRAM snapshot |
| `GET /api/devices` · `GET /api/audio/apps` | WASAPI audio devices & CoreAudio per-app active sessions |
| `POST /api/live/start` · `/stop` · `/clear` · `GET /status` | Live WASAPI capture control + transcript auto-save bundle |
| `GET /api/live/export?format=srt\|vtt\|jsonl\|txt` | Export active live subtitles |
| `POST /api/live/summarize` | AI summary of finalized live session subtitles |
| `GET /api/telemetry` | SSE stream of RMS, Peak, dBFS, speaking state & adaptive buffer |
| `GET /api/events` · `GET /api/state` · `POST /api/publish` | Live subtitle SSE stream (`LocalAgreement-2` + streaming tokens) |
| `GET /api/models/verify?lang=...` | Full 21-model Hex catalog + custom GGUFs + exact `top_choices` ranking + integrity status |
| `GET /api/models/found` | Read-only HuggingFace Hub cache GGUF header scanner |
| `POST /api/models/add-file` · `DELETE /api/models/custom/{id}` | Native Win32 `.gguf` importer & remover (`custom-<16 hex>`) |
| `POST /api/models/repair` · `POST /api/models/cancel/{id}` · `GET /api/models/progress` | Resumable `.gguf.partial` download (mirror fallback + SHA-256), clean & SSE progress |
| `POST /api/asr/load` · `POST /api/asr/unload` | In-process pure-Rust `transcribe.cpp` single-model load/unload |
| `GET /api/worker/status` · `POST /api/worker/restart` | Native Rust engine status (`transcribe.cpp`, `vad_loaded`, `load_ms`) & engine reload |
| `GET /api/local/providers` · `POST /connect` · `POST /unload` · `POST /api/local/bootstrap` | Headless LM Studio (`lms`) discovery/auto-start, Ollama & `llama-server` |
| `GET/POST /api/pipeline/config` · `GET /api/pipeline/diagnostics` | Persistent settings, presets, vocabulary, context turns & readiness |
| `GET /api/diagnostics/logs` · `POST /api/diagnostics/clear` | Structured warning/error diagnostics log (incl. missing Vulkan SDK) |
| `GET/POST /api/overlay/prefs` | Real-time sync of Movie Glass Overlay style, colors, position & Day/Dusk mode |
| `GET /api/sessions` · `GET /api/sessions/{id}/entries` · `GET /export` · `GET /api/search` | SQLite WAL + FTS5 BM25 history |
| `GET/POST /api/vault/*` · `DELETE /api/vault/providers/{id}` | Windows DPAPI (`CryptProtectData`) encrypted provider credentials |
| `POST /api/translate` · `POST /api/translate/benchmark` | Multi-provider streaming/sync translation & latency benchmark |
| `POST /api/anki/test` · `POST /api/anki/add` | Direct AnkiConnect v6 card creation |

## 3. UI Layering & Security Guarantees

- **Full-Viewport `<Portal>` Modals**: Every modal (`SettingsModal`, `SpeechModelPickerModal`, `StartupSplash`, `History`, `AI Summary`) mounts directly into `document.body` via SolidJS `<Portal>`, guaranteeing uniform frosted backdrop blur over the entire viewport without panel containment clipping.
- **Zero Plaintext API Keys on Disk**: Tier-2 API keys are encrypted via Windows **DPAPI (`CryptProtectData`)**; logs pass through `engine_core::redact_secrets`.
- **Read-Only External Cache**: `%LOCALAPPDATA%\hex\models\` is strictly read-only—SeaVoice never alters or deletes Hex's files.
- **DNS-Rebinding Protection**: Every HTTP/SSE endpoint validates `Host` against loopback unless `--allow-lan` is explicitly passed.
