# SeaVoice

**Authentic Sea Glass UI · OpenCode 35+ Providers · 3-Tier Compute Mesh (Local · Cloud API · 1-Click Cloud GPU) · Live Subtitles · Global Dictation · Dual-Channel Meetings · Screen OCR · Video Dubbing & Lip-Sync Studio**

## Architecture

- **Desktop UI (`apps/desktop`)**: Tauri v2 + SolidJS + Vite consuming authentic `sea-glass-ui` (`sea-glass.css`, `sea-glass-components.css`, single light source `light.ts`, 3 curated rooms + Dusk, 36/36 WCAG AA, opt-in Web Audio Foley, native Persian RTL + BiDi).
- **Native Rust Engine (`crates/`)**:
  - `engine-core`: LocalAgreement-2 (EN/CJK/FA), Adaptive VAD (`3–8s`), Dual-Channel `You/Them` Echo Guard, Secret Redactor.
  - `engine-storage`: SQLite WAL + FTS5 BM25 full-text search, Chapters, Dubbing Projects, SRT/Markdown export.
  - `engine-local-models`: 6-Category Local Model Manager, VRAM/Vulkan quant selection, resumable SHA-256 verification.
  - `engine-native-win`: App-Aware Rules matcher, Diff-throttled Screen OCR gate.
  - `engine-daemon`: Axum HTTP + SSE OBS Browser Source (RTL + DNS-rebinding guard) + read-only **MCP (`stdio`)** server.
- **TypeScript Core (`packages/`)**:
  - `@seavoice/sea-glass-kit`: 100% authentic `sea-glass-ui` CSS + runtime light/ripple/foley kit.
  - `@seavoice/ai`: Ported MIT OpenCode 35+ Provider Engine across Text, Transcription, Speech, and Vision.
  - `@seavoice/catalog`: Live `models.dev` catalog + 6-category Local Model Hub with explicit license risk tags.
  - `@seavoice/cloud-bridge`: Tier-3 1-Click Cloud GPU Bridge (Google Colab WebSocket handshake, Modal/RunPod serverless, BYO GPU node, budget cap & auto-idle shutdown).
- **Unified GPU Worker (`workers/gpu-worker`)**: Runs identically on Local CUDA GPU or Tier-3 Cloud GPU for HTDemucs separation, Per-Line Voice Cloning, Multi-Take incremental Dubbing, and Stage-3 Visual Lip-Sync (`FaceFusion EDTalk 256` / `MuseTalk 1.5 Realtime 25fps` / `LatentSync 1.6 512×512`).
- **CLI (`apps/cli`)**: `seavoice serve`, `seavoice mcp`, `seavoice history`, `seavoice search`, `seavoice models`.
