# Changelog

All notable changes to **SeaVoice** are documented in this file.

## [Unreleased]

### Live Translation Routing, Fallback Promotion & Pronoun Fidelity
- **Fallback promotion state machine**: per-route health (`fail_streak`, cooldowns, last error) in `DaemonState`; failures 1–3 are temporary failovers, and on the 4th consecutive primary failure a successful fallback hop is **promoted to primary** (persisted; the old primary is demoted to the end of the chain in a long cooldown, so routes cannot ping-pong). Threshold is configurable (`promote_after_failures`, default 4, 0 = never). Manual user switches always win over auto-promotion.
- **Mid-session model switching**: a `config_gen` watch aborts in-flight attempts and re-dispatches queued/pending lines under the new config (exactly-once finalize via per-utterance dispatch tokens); a pending-line reconciler finishes leftovers after switches, promotions, and provider connects.
- **Streaming fallback & guaranteed finalization**: fallback hops now stream tokens through the same route executor as the primary (previously a slow non-streaming path), primary probe deadlines tighten after the first failure, the chain is normalized on save/load (a chain containing only the primary itself is repaired from the legacy fallback fields), and every line always finalizes (`partial=false`) instead of stranding on `Streaming...`. Token/pre-translation lines are recorded server-side so the 4s state poll can no longer revert streamed translations.
- **Pronoun gender fidelity**: system-prompt rule plus conservative ASR `tā` repair (`他→她` only on strong evidence: a female role word after the pronoun in-line, or explicit 她 in the immediately preceding context; never with male role words present) and a gender-mismatch retry when a female referent comes back with masculine-only pronouns.
- **Fallback Models settings page** (new 6th settings tab): current primary card with fail streak, the ordered fallback chain with per-route health/cooldown status, reorder/remove/add, auto-promote threshold selector, and last-promotion record; Live header gained a Fallback Models button plus temporary-failover/promoted pills.
- **Diagnostics**: `/api/pipeline/diagnostics` now reports `config_gen`, `primary_fail_streak`, `promote_after_failures`, `promotions_count`, `last_promotion`, `live_pending_count`, and per-route `route_health`.
- **Bug fix**: `watch::send` without receivers silently dropped the new generation value, desyncing the channel from its atomic counter and wedging the next dispatch in a spin loop after the first promotion; generation bumps now use `send_modify`.
- **Docs**: fixed the duplicated README screenshot (the Live and English slots pointed at byte-identical files; the second slot now shows the Compute & Models cloud workspace) and removed the duplicate image file.

## [0.2.0] - 2026-12-24 — Pure-Rust `transcribe.cpp`, Cloud Provider Engine, Focused Live Translate & Vulkan Prerequisite UX

### Highlights
- **Switched Speech Recognition & VAD from Python to Pure Rust (`crates/engine-transcribe`)**:
  - Embedded `anomalyco/transcribe.cpp` (`transcribe-cpp = "=0.6.0"`) + `Silero VAD v6.2` (`silero-vad-v6.2-F32.gguf`) in-process with zero Python subprocesses.
  - Shipped all **21 pinned Hex GGUF models** with SHA-256 receipts, resumable `.gguf.partial` downloader (`HF_ENDPOINT` + `hf-mirror.com` fallback), bounded GGUF v2/v3 header validator, read-only `%LOCALAPPDATA%\hex\models\` reuse (`Shared from Hex`), HF Hub cache scanner, and native Win32 **`Add model file...`** importer.
  - Exact Hex `choices_for_language` 3-column comparison matrix (`Wrong words`, `Wait when you stop`, `Languages`, `Reads your vocabulary`, `Integrity`) + trailing subtitle-credit/silence-phrase filter + Qwen3-ASR `zh` code-switching fix.
- **Vulkan SDK Prerequisite Warning & In-App Downloader**:
  - Added `/api/system/prereqs` & `/api/system/install-vulkan` probing `VULKAN_SDK` / `glslc.exe`, `vulkan` Cargo feature, and `winget`.
  - Automatically logs missing Vulkan SDK warnings and displays an inline Sea Glass prerequisite card in **Compute & Models** with resumable LunarG SDK download (`MZ` PE verification), 1-click **Run Installer**, **winget** launcher, and official LunarG page link.
- **Focused Live Translate Experience & Sea Glass UI Polish**:
  - Streamlined the app strictly to **Live** + **Compute & Models** + clean 5-tab **Settings** (`Ctrl+K` search) — removed incomplete Dictate/Meetings/OCR/Dubbing/Cloud GPU workspaces.
  - Wrapped every modal (`SettingsModal`, `SpeechModelPickerModal`, `StartupSplash`, `History`, `AI Summary`) in SolidJS `<Portal>` so full-viewport frosted blur uniformly blurs the entire window without panel clipping.
  - Physically deleted the dead Dictate/Dubbing/Meetings/OCR/Colab code paths: 19 daemon endpoints, the OCR/dubbing/meeting/TTS engines in `features.rs`, the Python `workers/gpu-worker`, the `@seavoice/cloud-bridge` package, and the removed-workspace screenshots. The product runtime now contains zero Python code—the only Python file in the repository is the developer-only icon utility `scripts/gen_app_icon.py`—and every manifest reports version `0.2.0`.
  - Fixed `SpeechModelPickerModal` header alignment (`align-items: stretch`), language switch race condition (`refreshSeq`), comparison footer height parity, and widened topbar status chip (`320px`).

### Cloud Provider Engine (`crates/engine-providers`)
- **Embedded models.dev v2 Catalog**: Bundled **341 providers**, **11,957 models**, **15,253 API endpoints**, and a voice-provider overlay in `crates/engine-providers/assets/models-dev.v2.json.gz` with SHA-256 metadata (`meta.json`); runtime ETag/SHA-256 refresh and search routes (`/api/catalog/*`) plus **334** validated monochrome SVG provider logos in `apps/desktop/public/provider-logos/`.
- **Multi-Protocol Request/SSE Engine**: Provider/model/alias resolution, variants and reasoning-effort mapping, OpenAI Chat Completions & Responses, Anthropic Messages, Gemini, Cohere, and Bedrock Converse protocols, AWS SigV4 and Google ADC signing, remote model discovery, error classification (`429`/`402`/timeouts), retry policies, and automatic fallback routing.
- **Multi-Account DPAPI Vault v2**: Lossless one-time migration from legacy `vault.json` to `vault.v2.json` with backup (`vault.v1.bak.json`) and atomic writes; multiple accounts per provider with active-account selection, automatic failover on delete, per-account cooldown rotation after `429`/`402`, and environment-variable key detection.
- **OAuth 2.0 Presets & Hardening**: OpenRouter PKCE key exchange, OpenAI ChatGPT browser PKCE + device-code, GitHub Copilot, GitLab, xAI, Poe, and DigitalOcean flows with loopback callback landing page, redirect-URL paste fallback, fail-closed PKCE S256, HTTPS enforcement, cancel/abort and terminal-state guards (no stale-tab false success), provider event emission, expired-attempt pruning, and a per-credential token refresh concurrency lock.
- **Custom Providers & Verification**: Add/edit/delete OpenAI- and Anthropic-compatible custom providers and models with SSRF/metadata-address blocking on base URLs, stored keys never sent to caller-supplied override URLs, sensitive-header detection and URL/error redaction (`is_sensitive_header`, `redact_url`, `redact_text`), live connection verification, and model discovery.
- **Usage, Budgets & Privacy**: SQLite `usage_events` ledger with per-provider/session token, audio and USD cost summaries (`/api/usage/summary`, `/api/usage/events`), session/daily budget caps with `warn` / `fallback-local` / `pause-cloud` actions, per-role model preferences (`/api/models/prefs*`), and Privacy Mode that blocks all cloud calls and hides environment-key detection.
- **Provider Events & Stream Multiplexing**: Provider SSE (`/api/providers/events`) and a single-socket multiplexed SSE endpoint (`/api/stream`) fanning out `subtitle`, `telemetry`, `progress`, and `provider` events to avoid WebView2's 6-socket HTTP/1.1 limit.

### Provider UI, CLI & Security Hardening
- **Provider Connect & Model Management UI**: New `apps/desktop/src/components/providers/` dialogs (`ProviderConnectDialog`, `CustomProviderModal`, `CloudModelPickerModal`, `ManageModelsModal`, global `Ctrl+K` `QuickSwitcherModal`, `ProviderLogo`, formatting helpers) and Portal scroll locking (`lib/scrollLock.ts`), wired into **Compute & Models** for catalog browsing, multi-account vault management, OAuth/API-key/custom-endpoint onboarding, and usage/budget/privacy controls.
- **CLI & MCP Additions**: `seavoice` now exposes `auth` (list/login/logout/switch), `catalog` (providers/search/refresh), and `usage` subcommands; the read-only MCP server adds `list_providers`, `search_models`, and `get_usage_summary` tools alongside transcript tools.
- **Daemon Auth & Transport Hardening**: Every mutating route requires the per-install daemon token (`X-SeaVoice-Token` / Bearer), sensitive read endpoints require the same token, `--allow-lan` restricts unauthenticated traffic to `/`, `/api/health`, and QR-room-token companion paths, CORS uses an exact origin allowlist, cross-site requests without an allowed Origin are rejected, and exported provider configs are sanitized/redacted.
- **Latest Audit & Security Fixes**: Closed the latest audit findings across provider secret redaction (sensitive headers, URLs, and error bodies), SSRF guards on custom-provider test/discovery, OAuth terminal-state cancellation/pruning, sensitive-read token gating, and sanitized config export.
- **Tooling & CI**: Added `scripts/sync-models-dev.mjs` (reproducible catalog + SVG logo allowlist sanitizer with CLI/env paths), `scripts/gen_app_icon.py` (developer-only multi-size icon generator), `scripts/eval-golden.ts` golden evaluation harness, release packaging with version consistency checks, VC++ runtime DLL bundling and complete SHA-256 checksums, and CI steps that install UI dependencies, build the desktop UI, check `seavoice-desktop`, and run the full Rust workspace test suite.

## [0.1.0] - 2026-12-23 — Initial Public Release

### Highlights
- **Native Tauri v2 Desktop App (17.44 MB Release / 10.80 MB Portable Zip)** with embedded Rust Engine Daemon (**~42 MB RAM measured in real use**), Windows System Tray, Single-Instance Mutex, Windows Registry Autostart, and Draggable Click-Through Floating Sea Glass Overlay.
- **100% Authentic Sea Glass UI**: official `sea-glass.css` & `sea-glass-components.css`, single light source cursor tracking, 3 rooms (`sea`, `dune`, `mineral`) + `Dusk` twilight mode, opt-in Web Audio Foley, and complete **English / Persian (RTL) / Chinese** localization (`10/10` automated compliance audit).
- **Zero-PowerShell Native Windows Core**:
  - In-process Rust WinRT OCR (`39 ms` E2E, `0 VRAM`, zero temp files)
  - In-process Rust COM CoreAudio Audio Ducking (`11 ms`)
  - In-process Rust WinRT Speech Synthesis (`140 ms`)
  - Native Win32 transparent Drag-to-Select OCR Region Picker, `GetOpenFileNameW` media dialog, `RegisterHotKey` + `GetAsyncKeyState` Hold-to-Speak (`Ctrl+Alt+Space` / Middle Mouse), and DPAPI Credential Vault.
- **Live Subtitles & Real-Time Dubbing**: WASAPI loopback capture, Adaptive VAD (`3–8s`), streaming `LocalAgreement-2`, OBS Browser Source SSE with DNS-rebinding guard, `1 ms` LAN QR companion, AnkiConnect v6, and First-Run Setup Assistant diagnostics.
- **Global Hold-to-Speak Dictation & App-Aware Rules**: real foreground window matching auto-applying tone & target language before Win32 `SendInput` paste.
- **Dual-Channel Meetings & Built-in MCP Server**: `You`/`Them` echo guard, SQLite WAL + FTS5 BM25 search, AI Chapters & Action Items summarizer, SRT/Markdown export, CLI (`seavoice`), and read-only stdio MCP server (`seavoice mcp`).
- **Screen & Game OCR Translator**: Windows Native WinRT OCR, RapidOCR ONNX, Vision LLM (VLM), and continuous diff-throttled live overlay loop.
- **Video Dubbing & Stage-3 Visual Lip-Sync Studio**: `yt-dlp` ingest, `ffprobe`, `faster-whisper` CUDA auto-transcribe, acoustic speaker diarization, HTDemucs separation, 3-pass AI translation, Smart Fit (`≤ 1.5×`) FFmpeg mixing, HTTP `206 Range` video player, clickable cue timeline, Cast Panel, inline `<audio>` multi-take previews, OpenCV frontal-face shot router, and MuseTalk 1.5 / LatentSync 1.6 / FaceFusion EDTalk launchers.
- **3-Tier Compute & Model Hub**: 6-category local model hub with resumable SHA-256 downloads + 1-click runtime installers (`llama-server`, `HTDemucs`, `MuseTalk 1.5`), 35+ OpenCode Cloud Providers + `models.dev` sync, and Tier-3 Cloud GPU WebSocket bridge (`ws://127.0.0.1:8787/api/cloud/ws`) + Modal/RunPod/Colab support.
