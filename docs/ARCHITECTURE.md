# SeaVoice Architecture Reference

This document details SeaVoice's focused Live Translate architecture, pure-Rust `transcribe.cpp` speech engine, embedded models.dev cloud provider engine, HTTP/SSE API contract, storage schema, and Windows native primitives.

## 1. Monorepo Layout

```text
SeaVoice/
├── .cargo/config.toml              # Release TRANSCRIBE_CMAKE_ARGS + Vulkan shader subset
├── .github/workflows/ci.yml        # Frontend/UI build, Sea Glass audit, Rust tests & desktop check
├── apps/
│   ├── desktop/                    # Tauri v2 desktop shell + SolidJS/Vite Sea Glass frontend
│   │   ├── src/
│   │   │   ├── App.tsx             # Topbar (Live / Compute & Models / Status / Settings) + StartupSplash
│   │   │   ├── overlay.tsx         # Draggable click-through Movie Glass Overlay
│   │   │   ├── lib/
│   │   │   │   ├── daemon.ts       # Typed REST/SSE/Tauri IPC client + shared /api/stream multiplexer
│   │   │   │   ├── speakers.ts     # Shared speaker ID parser & Sea Glass color slot mapping
│   │   │   │   └── scrollLock.ts   # Ref-counted body scroll lock for Portal modals
│   │   │   ├── i18n/index.ts       # EN / FA (RTL) / ZH localization catalog
│   │   │   ├── components/         # SettingsModal (8 tabs), AboutSection, ModelDownloadManager,
│   │   │   │                       # RuntimeHardwareSection, SessionHistorySection, SpeechModelPickerModal,
│   │   │   │                       # LocalProvidersPanel, StartupSplash, FirstRunWizard, GlassSelect, ExitConfirmModal
│   │   │   │   └── providers/      # ProviderConnectDialog, CustomProviderModal, CloudModelPickerModal,
│   │   │   │                       # ManageModelsModal (embedded tab), ProviderLogo, format
│   │   │   └── workspaces/         # LiveWorkspace, ComputeHubWorkspace
│   │   ├── public/provider-logos/  # 334 validated monochrome SVG provider logos (models.dev sync)
│   │   └── src-tauri/              # Tauri v2 Rust host (System Tray, Global Movie Hotkeys, Single-Instance,
│   │                               # daemon-token IPC bridge, markers)
│   └── cli/                        # Unified CLI (`seavoice serve|mcp|history|search|models|auth|catalog|usage`)
├── crates/
│   ├── engine-core/                # Pure Rust: LocalAgreement-2, Consensus Lock, Hallucination Filter, Redactor, CJK guards
│   ├── engine-audio/               # WASAPI loopback/mic capture (`cpal`), 16kHz resampler, adaptive VAD, dBFS/Peak
│   ├── engine-diarize/             # Bundled WeSpeaker ResNet34-LM (ort load-dynamic, DirectML/CPU) + per-session clustering
│   ├── engine-transcribe/          # Pure Rust transcribe.cpp v0.6.0 + Silero VAD v6.2 + 21 Hex GGUFs + SHA-256 downloader
│   ├── engine-providers/           # Embedded models.dev v2 catalog (341 providers / 11,957 models), multi-account
│   │   ├── assets/                 # models-dev.v2.json.gz, meta.json, voice-overlay.json
│   │   └── src/                    # DPAPI Vault v2, OAuth PKCE/device/paste, multi-protocol request/SSE, cost/budget, SSRF guard
│   ├── engine-storage/             # SQLite WAL + FTS5 BM25, SRT/VTT/JSONL/TXT exporters, token/audio/cost usage ledger
│   ├── engine-local-models/        # Shared download progress event & local model manifest/catalog structs
│   ├── engine-native-win/          # Pure WinRT/COM/Win32: CoreAudio per-app sessions, DPAPI, GGUF picker, hotkeys, dialogs
│   ├── engine-mcp/                 # Strict read-only MCP 2025-11-25 server core (`#![forbid(unsafe_code)]`, 10 tools, resources, prompts)
│   └── engine-daemon/              # Axum HTTP/SSE daemon, /api/stream mux, opt-in localhost Streamable HTTP /mcp, streaming pipeline,
│                                   # provider API, watchdog recovery, OBS Source
├── packages/
│   ├── protocol/                   # Shared Zod & TypeScript schemas
│   ├── ai/                         # TypeScript multi-provider AI client package (OpenCode-inspired dialects & redaction;
│   │                               # runtime cloud routing now lives in crates/engine-providers)
│   ├── catalog/                    # Curated 6-category local model catalog (`LOCAL_MODEL_CATALOG`)
│   └── sea-glass-kit/              # Official sea-glass.css, sea-glass-components.css, Dusk & RTL kit
└── scripts/
    ├── audit-seaglass.mjs          # Automated Sea Glass compliance contract audit
    ├── benchmark-seavoice.ps1      # Live Release cold launch, idle RAM & API benchmark
    ├── eval-golden.ts              # Headless golden evaluation suite (daemon API/SSE/security/performance)
    ├── fetch-bundled-runtimes.ps1  # Pinned SHA-256/SHA-512 fetcher for bundled runtime/ (llama-server, VAD, diarize)
    ├── gen_app_icon.py             # Developer-only multi-size icon generator (not required to build/run the app)
    ├── package-release.ps1         # Portable Windows x64 release bundler (version check, VC runtime, checksums)
    └── sync-models-dev.mjs         # Reproducible models.dev v2 catalog + SVG logo allowlist sanitizer/sync
```

## 2. Engine Daemon HTTP / SSE API (`127.0.0.1:8787`)

All routes enforce `host_allowed()` DNS-rebinding protection (localhost-only by default; private RFC1918 LAN allowed only with `--allow-lan`). Mutating requests (`POST`/`PUT`/`PATCH`/`DELETE`) and sensitive read endpoints require the per-install daemon token (`X-SeaVoice-Token`, obtained by the Tauri shell over IPC; see Section 3).

| Method & Path | Purpose |
|---|---|
| `GET /` | Transparent RTL-ready OBS Browser Source & LAN Mobile Companion page |
| `GET /api/health` | Daemon health & version |
| `GET /api/hardware` | GPU (`nvidia-smi`), Vulkan DLL, VRAM & LAN IP probe |
| `GET /api/system/memory` | Single-process daemon RSS & GPU VRAM snapshot |
| `GET /api/system/prereqs` · `POST /api/system/verify-runtime` | Bundled runtime (`runtime/` Vulkan ASR, `llama-server`, Silero VAD v6.2, `engine-diarize`) hardware status & self-test (no in-app prerequisite downloads) |
| `GET /api/system/watchdog` · `POST /api/system/recover` | Crash sentinel, sanitized panic reports, component heartbeats/stalls & soft/hard recovery |
| `GET/POST /api/system/autostart` · `POST /api/system/pick-file` | Windows Registry autostart toggle & native Win32 file dialog |
| `GET /api/devices` · `GET /api/audio/apps` · `POST /api/audio/duck` | WASAPI audio devices, CoreAudio per-app sessions & audio ducking |
| `GET /api/active-app` · `GET /api/app-rules` | Foreground app probe & per-app tone/target-language rules |
| `POST /api/live/start` · `/pause` · `/resume` · `/stop` · `/clear` · `GET /api/live/status` | Live WASAPI capture control, instant pause/resume & transcript auto-save bundle |
| `GET /api/live/export?format=srt\|vtt\|jsonl\|txt` · `POST /api/live/summarize` · `POST /api/live/retranslate` | Export active live subtitles, AI summary & re-translate recent lines |
| `GET /api/telemetry` · `GET /api/state` · `GET /api/events` · `POST /api/publish` | Telemetry SSE stream, state snapshot, legacy subtitle SSE stream, manual subtitle publish |
| `GET /api/stream` | Unified SSE multiplexer emitting `subtitle`, `telemetry`, `progress` & `provider` named events from one socket |
| `GET /api/qr` · `GET /api/room/translate` | LAN SVG QR code (embeds room token) & QR-authenticated companion translation |
| `GET /api/sessions` · `PATCH/DELETE /api/sessions/{id}` · `POST /api/sessions/prune` · `GET /api/sessions/{id}/entries` · `GET /api/sessions/{id}/export` · `GET /api/sessions/{id}/speakers` · `PATCH /api/sessions/{id}/speakers/{speaker_id}` · `POST /api/sessions/{id}/speakers/merge` · `DELETE /api/sessions/{id}/voice-data` · `GET /api/search` | SQLite WAL + FTS5 BM25 history, rename/delete/prune, per-session speaker clusters/merge/pronoun hint, voice-data cleanup, speaker-tagged export (`?speakers=1`) & full-text search |
| `POST /api/lookup` | Cached single-word dictionary lookup through the active translator |
| `GET/POST /api/pipeline/config` · `GET /api/pipeline/diagnostics` | Persistent settings, presets, vocabulary, context turns, privacy/budget config & readiness |
| `GET/POST /api/overlay/prefs` | Real-time sync of Movie Glass Overlay style, colors, position & Day/Dusk mode |
| `GET /api/diagnostics/logs` · `POST /api/diagnostics/clear` | Structured warning/error diagnostics log (incl. missing Vulkan SDK) |
| `GET /api/models/manager` · `POST /api/models/download-url` · `POST /api/models/import-llm` · `DELETE /api/models/local/{id}` · `POST /api/models/open-folder` · `POST /api/models/clean-partials` | ComfyUI-style unified Local Model Download Manager (inventory, SSRF-guarded URL download with GGUF verification & live MB/s progress, local LLM GGUF import, safe delete/unload, open models folder & clean `.partial` files) |
| `GET /api/models/installed` · `GET /api/models/catalog` · `GET /api/models/verify?lang=...` | Installed model manifest, downloadable catalog, 21-model Hex catalog + custom GGUFs + `top_choices` ranking & integrity |
| `POST /api/models/download` · `POST /api/models/repair` · `POST /api/models/cancel/{id}` · `GET /api/models/progress` | Resumable `.gguf.partial` download (mirror fallback + SHA-256), repair, cancel & SSE progress |
| `GET /api/models/found` · `POST /api/models/add-file` · `DELETE /api/models/custom/{id}` | Read-only HuggingFace cache GGUF header scanner, native Win32 `.gguf` import & custom model removal (`custom-<16 hex>`) |
| `POST /api/asr/load` · `POST /api/asr/unload` · `GET /api/worker/status` · `POST /api/worker/restart` | In-process pure-Rust `transcribe.cpp` single-model load/unload & engine status/reload |
| `GET /api/local/providers` · `POST /api/local/providers/connect` · `/unload` · `POST /api/local/bootstrap` | Headless LM Studio (`lms`) discovery/auto-start, Ollama & `llama-server` |
| `GET /api/llm/status` · `POST /api/llm/start` · `POST /api/llm/stop` | Managed local LLM (`llama-server`) lifecycle |
| `GET /api/media/file` | Local media file streaming (sensitive read endpoint) |
| `GET /api/catalog/status` · `POST /api/catalog/refresh` | Embedded models.dev v2 catalog metadata, `ETag`/`SHA-256` refresh, live connected `/models` sync & `unavailable_routes` |
| `GET /api/catalog/providers` · `GET /api/catalog/providers/{id}` · `GET /api/catalog/providers/{id}/models` · `GET /api/catalog/models/search` | Provider/model browsing, filters, custom providers & cross-catalog search |
| `GET/POST /api/vault/v2/accounts` · `PATCH/DELETE /api/vault/v2/accounts/{id}` · `POST /api/vault/v2/accounts/{id}/activate` | Multi-account DPAPI Vault v2 (upsert, update, delete/failover, activate) |
| `GET /api/vault/providers` · `POST /api/vault/connect` · `DELETE /api/vault/providers/{id}` | Legacy single-key vault compatibility (mirrored into Vault v2) |
| `GET/POST /api/providers/custom` · `PUT/DELETE /api/providers/custom/{id}` | Custom OpenAI/Anthropic-compatible provider CRUD (SSRF-guarded) |
| `POST /api/providers/test` · `POST /api/providers/discover-models` | Live connection verification & remote model discovery |
| `GET /api/providers/config/export` · `POST /api/providers/config/import` | Sanitized config export & validated import |
| `GET /api/providers/events` | Provider SSE (`credential.updated`, `credential.switched`, `catalog.refreshed`, `provider.health`, …) |
| `GET /api/oauth/presets` · `POST /api/oauth/start` · `GET /api/oauth/status/{attempt}` · `POST /api/oauth/paste` · `POST /api/oauth/cancel/{attempt}` | Preset-driven OAuth 2.0 PKCE/device flows, polling, redirect-URL paste fallback & cancellation |
| `GET/PUT /api/models/prefs` · `POST /api/models/prefs/bulk` | Per-role model preferences stored in SQLite |
| `GET /api/usage/summary` · `GET /api/usage/events` | Token/audio/cost usage ledger summary, budget status & recent events |
| `POST /api/translate` · `POST /api/translate/batch` · `POST /api/translate/benchmark` | Multi-provider guarded translation (leak/echo retry + fallback + cache), concurrent batch endpoint & latency benchmark |
| `POST /api/anki/test` · `POST /api/anki/add` | Direct AnkiConnect v6 card creation |
| `POST /mcp` · `GET /api/mcp/info` · `POST /api/mcp/http-toggle` · `POST /api/mcp/self-check` | Opt-in localhost-only Streamable HTTP MCP endpoint (`mcp_http_enabled`, Bearer token required) & Desktop MCP diagnostics/config helpers |

## 3. UI Layering & Security Guarantees

- **Full-Viewport `<Portal>` Modals**: Every modal (`SettingsModal`, `SpeechModelPickerModal`, `ProviderConnectDialog`, `CustomProviderModal`, `CloudModelPickerModal` with embedded Manage tab, `StartupSplash`, `History`, `AI Summary`) mounts directly into `document.body` via SolidJS `<Portal>` with ref-counted scroll locking (`lib/scrollLock.ts`), guaranteeing uniform frosted backdrop blur over the entire viewport without panel containment clipping.
- **Per-Install Daemon Token**: The daemon generates a per-install token in `%LOCALAPPDATA%\SeaVoice\daemon-token.txt`. All mutating endpoints (`POST`/`PUT`/`PATCH`/`DELETE`) require it via the `X-SeaVoice-Token` header (or Bearer); sensitive read endpoints (`/api/qr`, `/api/sessions*`, `/api/search`, `/api/live/export`, `/api/vault/providers`, `/api/vault/v2/accounts`, `/api/providers/custom`, `/api/providers/config/export`, `/api/usage/*`, `/api/models/prefs`, `/api/diagnostics/logs`, `/api/media/file`, `/api/pipeline/config`, `/api/models/found`, `/api/models/manager`) also require it. In `--allow-lan` mode, unauthenticated requests are limited to `/`, `/api/health`, and companion live paths (`/api/state`, `/api/events`, `/api/room/translate`) carrying a valid QR room token. Token comparisons are constant-time.
- **Origin & DNS-Rebinding Guards**: CORS allows only the Tauri webview, loopback, and (when enabled) LAN origin patterns—never `*`. Cross-site requests without an allowed `Origin` are rejected, and `Host` is validated on every route.
- **Zero Plaintext API Keys on Disk**: Vault v2 (`vault.v2.json`) stores API keys and OAuth tokens encrypted with Windows **DPAPI (`CryptProtectData`)** via atomic file replacement, migrates legacy `vault.json` once (preserving `vault.v1.bak.json`), and supports multiple accounts per provider with automatic 429/402 cooldown rotation. API responses expose only redacted hints/metadata; logs and errors pass through `engine_providers::secret` / `engine_core::redact_secrets`.
- **OAuth Safety**: HTTPS-only authorize/token endpoints (except loopback callbacks), fail-closed PKCE S256, loopback-only callback listener, redirect-URL paste fallback, terminal-state locking with attempt cancellation/pruning (cancelled attempts can never report success or persist tokens), and a per-credential refresh concurrency lock.
- **SSRF & Custom Endpoint Guards**: Custom provider base URLs, verification, and model discovery reject non-HTTP(S) schemes and metadata/link-local/unspecified/broadcast targets (including IPv4-mapped/compatible IPv6 forms) via `is_ssrf_blocked_url`, while permitting explicit loopback for local servers; stored vault keys are never sent to caller-supplied override URLs. Sensitive headers (`Authorization`, API-key headers, cookies, etc.) and URL/error text are redacted via `engine_providers::secret` before diagnostics or config export.
- **Privacy Mode & Budget Caps**: Privacy Mode blocks all cloud provider calls (local models only) and hides environment-key detection. Session/daily USD budget caps enforce `warn`, `fallback-local`, or `pause-cloud` actions before cloud calls, backed by the SQLite `usage_events` ledger (tokens, reasoning/cache tokens, audio seconds, latency, cost).
- **Translation Routing, Promotion & Mid-Session Switching**: The live dispatcher (`pipeline.rs` + `live_pro.rs`) keeps per-route health (fail streak, cooldown kind/until, last error), `promotion_history` (last 20), and queue/skip/hop counters keyed by canonical provider+model+variant. The fallback chain is normalized on save/load with legacy `fallback_provider_id`/`fallback_model` kept synchronized (so deleting the last hop never resurrects it). Failures 1…N−1 are temporary failovers (N = `promote_after_failures`, default 4, 0 = off; `PRIMARY_ATTEMPT_TIMEOUT` 12s, `PRIMARY_PROBE_TIMEOUT` 8s); on the Nth consecutive primary failure a successful fallback hop is promoted to primary and persisted, updating cooldown/streak/history before bumping `config_gen` so woken tasks never ping-pong. An empty fallback chain logs instead of parking the primary in cooldown. A `config_gen` watch channel (bumped via `send_modify` and compared watch-to-watch) races every in-flight attempt; `api_pipeline_set` only resets route health and re-dispatches when the active translation route (or `target_language` / turning `privacy_mode` on) changes, and local provider connects/bootstraps clear stale variants, normalize the chain, emit `route.config_switched`, and reconcile pending lines. Globally unique dispatch tokens guard finalize/DB writes and abort superseded streaming loops (`DISPATCH_SUPERSEDED`), pruning entries on finalize/clear, while `reconcile_pending_translations` uses `Weak<()>` ownership so only orphaned or >30s entries are re-spawned (called on route switches, promotions, local connect/bootstrap, and Vault v2 upsert/patch/activate). Pronoun fidelity applies only to Chinese/`auto` sources via a system-prompt rule, predicate-based `他→她` normalization (preserving possessives like `他老婆`/`他的妈妈`, `他们`, and non-pronouns like `其他`, and stopping on mixed `他`+`她` or male-role context turns), and a masculine-only retry targeting the current line.
- **Read-Only External Cache**: `%LOCALAPPDATA%\hex\models\` is strictly read-only—SeaVoice never alters or deletes Hex's files.
- **Strict Tauri CSP**: The desktop webview ships with `default-src 'self'`, `object-src 'none'`, `frame-src 'none'`, and `connect-src` limited to `'self'`, loopback HTTP/WebSocket, and `https:`.
