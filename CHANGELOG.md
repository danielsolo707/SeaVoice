# Changelog

All notable changes to **SeaVoice** are documented in this file.

## [0.1.0] - 2026-12-23 — Initial Public Release

### Highlights
- **Native Tauri v2 Desktop App (17.44 MB Release / 10.80 MB Portable Zip)** with embedded Rust Engine Daemon (**12.27 MB idle RAM**), Windows System Tray, Single-Instance Mutex, Windows Registry Autostart, and Draggable Click-Through Floating Sea Glass Overlay.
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
