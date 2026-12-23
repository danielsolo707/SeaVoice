# SeaVoice Architecture Reference

This document details SeaVoice's multi-layer architecture, module boundaries, HTTP/SSE/WebSocket API contract, storage schema, and Windows native security primitives.

## 1. Monorepo Layout

```text
SeaVoice/
├── apps/
│   ├── desktop/                    # Tauri v2 native desktop shell + SolidJS/Vite frontend
│   │   ├── src/
│   │   │   ├── App.tsx             # Topbar, Sea Glass room/Dusk/Foley/i18n switcher, 6 workspaces
│   │   │   ├── overlay.tsx         # Draggable click-through Floating Glass Overlay
│   │   │   ├── lib/daemon.ts       # Typed REST/SSE/Tauri IPC client
│   │   │   ├── i18n/index.ts       # Full EN / FA (RTL) / ZH localization catalog
│   │   │   └── workspaces/         # Live, Dictate, Meetings, Ocr, Dubbing, ComputeHub
│   │   └── src-tauri/              # Tauri v2 Rust host (System Tray, Single-Instance, embedded daemon)
│   └── cli/                        # Unified CLI (`seavoice serve|mcp|history|search|models`)
├── crates/
│   ├── engine-core/                # Pure Rust: LocalAgreement-2, AdaptiveMaxSpeech, Echo Guard, Redactor
│   ├── engine-audio/               # Real Windows WASAPI loopback/mic capture (`cpal`), 16kHz resampler, streaming partials
│   ├── engine-storage/             # SQLite WAL + FTS5 BM25, Chapters, Dub Projects, SRT/MD exporters
│   ├── engine-local-models/        # 6-category catalog, resumable SHA-256 downloads, Win32 Job-Object supervisor
│   ├── engine-native-win/          # Pure native Rust WinRT OCR/TTS, COM CoreAudio ducking, DPAPI vault, Win32 hotkeys/dialogs
│   └── engine-daemon/              # Axum HTTP/SSE/WS daemon, live pipeline, OBS Browser Source, MCP stdio
├── packages/
│   ├── protocol/                   # Shared Zod & TypeScript schemas
│   ├── ai/                         # Ported MIT OpenCode 35+ cloud provider engine
│   ├── catalog/                    # 6-category local catalog + live models.dev sync + VRAM recommender
│   ├── cloud-bridge/               # Tier-3 Colab / Modal / RunPod / BYO GPU client & budget tracker
│   └── sea-glass-kit/              # Official sea-glass.css, sea-glass-components.css, Dusk & RTL kit, light/foley runtime
├── workers/
│   └── gpu-worker/                 # Unified Python CUDA/ONNX worker (runs locally or on Tier-3 Cloud GPU)
└── scripts/
    ├── audit-seaglass.mjs          # Automated Sea Glass compliance contract audit
    ├── benchmark-seavoice.ps1      # Live Release cold launch, idle RAM, API & WinRT OCR benchmark
    └── package-release.ps1         # Portable Windows x64 release bundler
```

## 2. Engine Daemon HTTP / SSE / WebSocket API (`127.0.0.1:8787`)

All routes pass through `host_allowed()` DNS-rebinding protection (localhost-only by default; private RFC1918 LAN allowed only with `--allow-lan`).

| Method & Path | Purpose |
|---|---|
| `GET /` | Transparent RTL-ready OBS Browser Source & LAN Mobile Companion page |
| `GET /api/health` | Daemon health & version |
| `GET /api/hardware` | Real NVIDIA CUDA (`nvidia-smi`), Vulkan, VRAM quant recommendation & LAN IP |
| `GET /api/devices` | Real Windows WASAPI loopback outputs & microphone inputs |
| `GET /api/active-app` | Active foreground Win32 window process & matched App-Aware rule |
| `GET /api/qr` | Live SVG QR code for LAN companion (`~1 ms`) |
| `POST /api/live/start` · `/stop` · `GET /status` | Start/stop WASAPI loopback and/or mic capture |
| `GET /api/telemetry` | SSE stream of live RMS, Peak, VAD speaking state & adaptive buffer duration |
| `GET /api/events` · `GET /api/state` · `POST /api/publish` | Live subtitle SSE stream (`LocalAgreement-2` partials + finals) |
| `GET/POST /api/pipeline/config` | Persistent (`settings.json`) ASR/MT routing, target language & vocabulary |
| `GET /api/pipeline/diagnostics` | Live first-run readiness status & actionable ASR/MT diagnostics |
| `GET/POST /api/overlay/prefs` | Real-time sync of overlay layout, font size, opacity, room & Day/Dusk mode |
| `GET /api/sessions` · `GET /api/sessions/{id}/export` | Session listing + SRT / Markdown export |
| `GET /api/search?q=...` | SQLite FTS5 BM25 full-text search across original & translated lines |
| `POST /api/meetings/summarize` | AI meeting chapters & action items persisted into SQLite `chapters` |
| `GET/POST /api/vault/*` · `DELETE /api/vault/providers/{id}` | Windows **DPAPI** (`CryptProtectData`) encrypted provider credentials |
| `POST /api/translate` · `POST /api/dub/translate-cues` | Multi-provider OpenCode translation (+ automatic fallback + 3-pass dub batching) |
| `POST /api/dictate/paste` · `GET /api/dictate/status` · `POST /api/dictate/hotkey/toggle` | Win32 `SendInput` paste with App-Aware rules + global Hold-to-Speak (`Ctrl+Alt+Space` / Middle Mouse) or Tap Toggle |
| `POST /api/tts/speak` · `POST /api/audio/duck` | Live Voice Dubbing TTS (OpenAI / ElevenLabs / Native WinRT) + Native COM CoreAudio ducking |
| `POST /api/ocr/region` · `POST /api/ocr/pick-region` · `/api/ocr/loop/{start,stop,status}` | Win32 GDI capture + Native WinRT OCR (`39 ms`) / RapidOCR ONNX / Vision LLM + continuous diff-throttled loop |
| `GET /api/models/catalog` · `POST /download` · `POST /cancel/{id}` · `GET /progress` · `POST /install-runtime` | Resumable HTTP Range + SHA-256 model downloads, SSE progress, and 1-click runtime installers |
| `GET/POST /api/llm/{status,start,stop}` | Supervised local `llama-server` GGUF inference server |
| `GET/POST /api/worker/{status,start,stop,connect,provision,proxy}` · `GET /colab-bootstrap` | Supervised local CUDA GPU Worker (Win32 Job-Object) & Tier-3 Cloud GPU bridge |
| `GET /api/cloud/ws` | Real Axum WebSocket handshake endpoint for zero-copy Colab worker binding |
| `GET /api/media/file?path=...` | Local video/audio streaming with **HTTP `206 Partial Content` Range** support (4 MB chunks) |
| `POST /api/vad/analyze` | Silero VAD v6 ONNX speech segment detection |
| `GET/POST /api/system/autostart` · `POST /api/system/pick-file` | Native Win32 Registry autostart & Explorer media picker |
| `POST /api/anki/test` · `POST /api/anki/add` | Direct AnkiConnect v6 card creation |

## 3. Security & Process Isolation

- **Zero Plaintext API Keys on Disk**: all Tier-2 cloud API keys are encrypted via Windows **DPAPI (`CryptProtectData`)** tied to the current Windows user profile; all logs and error messages run through `engine_core::redact_secrets`.
- **Zero Orphan Processes**: every child server (`python -m seavoice_worker.server`, `llama-server.exe`) is assigned to a Windows **`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`** Job Object so OS kernel cleanup terminates workers automatically even if the parent crashes.
- **DNS-Rebinding Protection**: every HTTP/SSE/WS endpoint validates the `Host` header strictly against loopback (`127.0.0.1`, `localhost`, `[::1]`) unless `--allow-lan` is explicitly enabled.
- **Single-Instance Safety**: the Tauri desktop app acquires a Win32 Named Mutex (`Local\SeaVoiceDesktopSingleInstance`) on startup to prevent port 8787 collisions.

## 4. Storage Schema (`SQLite WAL + FTS5`)

Stored at `%LOCALAPPDATA%\SeaVoice\seavoice.db`:
- `sessions (id, title, mode, started, ended, notes)`
- `entries (id, session_id, ts, dur, speaker, lang, original, translation)`
- `entries_fts` (`VIRTUAL TABLE USING fts5(original, translation, tokenize='unicode61')` with insert/delete triggers for instant Persian + English BM25 search)
- `chapters (id, session_id, start_ts, title, summary)`
- `dub_projects (project_id, title, updated_at, payload_json)`
