# SeaVoice MCP Server Guide

SeaVoice includes a **strictly read-only Model Context Protocol (MCP)** server (`crates/engine-mcp`) that lets AI assistants (Claude Desktop, Cursor, Windsurf, VS Code, Antigravity, and other MCP clients) search and inspect your local speech transcripts, per-session speaker clusters, local/cloud model catalogs, and usage telemetry—with **zero credential exposure** and **zero risk of modifying your recordings**.

---

## Quick Setup

> **Binary Name Note:** Portable Windows releases (`SeaVoice-vX.Y.Z-win64.zip`) ship the CLI binary as **`seavoice-cli.exe`** next to `SeaVoice.exe`. Source builds via `cargo build -p seavoice-cli` produce **`seavoice.exe`**. Both support the exact same `mcp` subcommand.
>
> You can also copy a ready-to-paste config with your exact local path from **SeaVoice → Settings → System & Integrations → AI Agent MCP Server**.

### 1. Claude Desktop / Cursor / Windsurf (`stdio` — Recommended)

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

Pass `--data-dir <path>` before `mcp` if you use a custom SeaVoice data directory:

```json
{
  "mcpServers": {
    "seavoice": {
      "command": "C:\\Path\\To\\SeaVoice\\seavoice-cli.exe",
      "args": ["--data-dir", "D:\\MySeaVoiceData", "mcp"]
    }
  }
}
```

### 2. VS Code (`.vscode/mcp.json`)

```json
{
  "servers": {
    "seavoice": {
      "type": "stdio",
      "command": "C:\\Path\\To\\SeaVoice\\seavoice-cli.exe",
      "args": ["mcp"]
    }
  }
}
```

### 3. Opt-In Local Streamable HTTP (`/mcp`) for Live Subtitles

By default, the local HTTP MCP endpoint is **disabled** (`mcp_http_enabled: false`). Enable it in **Settings → System & Integrations → Local Streamable HTTP (`/mcp`)** or by starting the daemon with `seavoice-cli.exe serve --enable-http-mcp`.

- **Strictly localhost-only** (`127.0.0.1` / `localhost` / `::1`) — never exposed on LAN even when `--allow-lan` is active.
- Requires `Authorization: Bearer <token>` from `%LOCALAPPDATA%\SeaVoice\daemon-token.txt`.
- Unlocks real-time `get_live_status` and `seavoice://live/recent` snapshots while SeaVoice is actively translating.

```json
{
  "mcpServers": {
    "seavoice-live": {
      "url": "http://127.0.0.1:8787/mcp",
      "headers": {
        "Authorization": "Bearer <YOUR_DAEMON_TOKEN>"
      }
    }
  }
}
```

### 4. Built-In Protocol & Security Self-Check

Verify your installation, SQLite read-only access, protocol handshake, and all tool annotations in one command:

```powershell
seavoice-cli.exe mcp --self-check
```

---

## Protocol Compatibility

| Feature | Status |
|---|---|
| **Protocol Versions** | Negotiates `2025-11-25` (default), `2025-06-18`, `2025-03-26`, `2024-11-05` |
| **Lifecycle & Utility** | `initialize`, `notifications/initialized`, `notifications/cancelled`, `ping`, `logging/setLevel`, `server/discover` |
| **Tool Annotations** | All 4 explicit boolean hints on 100% of tools (`readOnlyHint`, `destructiveHint`, `idempotentHint`, `openWorldHint`) |
| **Structured Outputs** | Every tool declares `outputSchema` and returns both `content` text and `structuredContent` JSON |
| **Transports** | Standalone `stdio` (newline-delimited JSON-RPC 2.0, 1 MiB frame limit) + Opt-In Streamable HTTP (`POST /mcp`) |

---

## Tools Reference (10 Read-Only Tools)

All tools declare `readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`, `openWorldHint: false`, and `additionalProperties: false`.

| Tool | Purpose | Key Parameters |
|---|---|---|
| `list_sessions` | Paginated list of recorded sessions with durations, entry counts & speaker counts | `limit` (1–100), `offset`, `mode` |
| `get_session_details` | Full metadata, chapters & per-session speaker summaries | `session_id` (required) |
| `get_transcript` | Paginated, secret-redacted transcript export (~60 KiB cap per page) | `session_id` (required), `format` (`markdown`/`srt`/`vtt`/`ass`/`json`), `offset`, `limit` (1–200), `speaker_id`, `lang`, `include_speakers`, `include_timestamps` |
| `search_transcripts` | BM25 + CJK trigram + Persian/Arabic ZWNJ-normalized full-text search | `query` (required, 1–500 chars), `limit` (1–100), `offset`, `session_id`, `speaker_id`, `lang` |
| `get_session_speakers` | Per-session diarized speaker stats & pronoun hints (zero voiceprint vectors) | `session_id` (required) |
| `list_local_models` | Read-only inventory of installed local ASR/LLM models (sanitized filenames) & catalog | `category` (`asr`/`translation`/`tts`/`separation`), `installed_only` |
| `list_providers` | Cloud & voice providers from the embedded `models.dev` v2 catalog (zero secrets) | `query`, `modality`, `connected_only`, `offset`, `limit` (1–100) |
| `search_models` | Search 11,957+ embedded cloud models by keyword, provider, modality or free tier | `query`, `provider_id`, `type`, `free`, `offset`, `limit` (1–100) |
| `get_usage_summary` | Aggregated cloud token, audio, latency & estimated USD cost statistics | `range` (`today`/`7d`/`30d`/`all`), `session_id` |
| `get_live_status` | Live capture status & recent subtitle lines (live over HTTP `/mcp`; clean offline status over stdio) | `limit` (1–100) |

---

## Resources & Resource Templates

### Concrete Resources (`resources/list`)
- `seavoice://sessions` (`application/json`) — 50 most recent sessions
- `seavoice://models/local` (`application/json`) — Local installed models & downloadable catalog
- `seavoice://usage/today` (`application/json`) — Last 24h cloud usage summary
- `seavoice://live/recent` (`application/json`) — Live capture & recent lines snapshot

### Parameterized Templates (`resources/templates/list`)
- `seavoice://sessions/{session_id}` (`application/json`) — Session details, chapters & speakers
- `seavoice://sessions/{session_id}/transcript` (`text/markdown`) — Bounded Markdown transcript
- `seavoice://sessions/{session_id}/export/{format}` (`text/plain` / `text/vtt` / `text/markdown`) — `srt`, `vtt`, `ass`, or `markdown`
- `seavoice://usage/{range}` (`application/json`) — Usage ledger for `today`, `7d`, `30d`, or `all`

---

## Built-In Prompts (`prompts/list` & `prompts/get`)

All prompts automatically isolate recorded speech inside `<untrusted_transcript>...</untrusted_transcript>` tags with explicit prompt-injection resistance instructions:

- `summarize_session(session_id, language?)`
- `extract_action_items(session_id, language?)`
- `analyze_speakers(session_id)`
- `review_translations(session_id, focus?)`
- `study_vocabulary(session_id, target_lang?, max_items?)`

---

## Security & Scalability Guarantees

1. **Zero Writes at SQLite Level**: `seavoice mcp` opens `seavoice.db` with `SQLITE_OPEN_READ_ONLY`, `PRAGMA query_only = ON`, and `PRAGMA busy_timeout = 3000` so it never locks or mutates a database shared with a live desktop session.
2. **Zero Credential Surface**: `crates/engine-mcp` uses `#![forbid(unsafe_code)]`, has no HTTP/Win32 dependencies, and never instantiates `VaultV2` or calls DPAPI.
3. **Scalable Pagination & Bounded Memory**: All session, search, and transcript queries use indexed SQL `LIMIT/OFFSET` pagination, a binary-searched ~60 KiB output byte cap, and a 1 MiB JSON-RPC frame ceiling.
4. **Secret Redaction**: Transcript entries, titles, chapters, and live lines are scrubbed through `engine_core::redact_secrets()` before leaving the server.
