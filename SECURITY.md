# Security Policy

SeaVoice is built with a strict local-first, least-privilege security posture. This document explains how to report vulnerabilities and summarizes the security controls protecting users of the SeaVoice desktop app, local daemon, and built-in MCP server.

## Supported Versions

| Version | Supported |
|---|---|
| `0.3.x` | Yes |
| `< 0.3.0` | No — please upgrade to the latest release |

## Reporting a Vulnerability

Please **do not** open public GitHub issues for security vulnerabilities.

1. Use **GitHub Security Advisories** (`Security → Advisories → Report a vulnerability`) on [danielsolo707/SeaVoice](https://github.com/danielsolo707/SeaVoice/security/advisories/new).
2. Include reproduction steps, affected version/commit, and potential impact.
3. We aim to acknowledge reports within **48 hours** and provide a coordinated remediation timeline.

---

## Security Architecture Highlights

### 1. Strict Read-Only MCP Server (`crates/engine-mcp`)
- **`#![forbid(unsafe_code)]`** across the entire `engine-mcp` crate, with zero outbound network dependencies, zero process spawning, and zero filesystem writes.
- **Database-Enforced Read-Only Mode**: `seavoice mcp` opens SQLite with `SQLITE_OPEN_READ_ONLY` + `PRAGMA query_only = ON` + `PRAGMA busy_timeout = 3000` (and creates no files if no database exists yet).
- **Zero Credential / DPAPI Exposure**: The MCP server never opens `VaultV2`, never invokes Windows DPAPI (`CryptUnprotectData`), and never reads secret environment variables. `list_providers` reads only public `provider_id` metadata.
- **Explicit Tool Annotations**: 100% of tools declare all four boolean MCP hints (`readOnlyHint: true`, `destructiveHint: false`, `idempotentHint: true`, `openWorldHint: false`) plus strict JSON Schemas (`additionalProperties: false`) and `outputSchema`.
- **Prompt-Injection & Secret-Leak Defenses**: Transcript text passes through `engine_core::redact_secrets()`, MCP prompts isolate transcript text inside `<untrusted_transcript>` boundaries, responses cap at ~60 KiB with pagination, and stdio/HTTP JSON-RPC frames enforce a strict 1 MiB ceiling.
- **Opt-In Streamable HTTP (`/mcp`)**: Disabled by default (`mcp_http_enabled: false`). When explicitly enabled, it binds strictly to loopback (`127.0.0.1` / `localhost` / `::1` — never exposed in `--allow-lan` mode) and enforces constant-time Bearer/`X-SeaVoice-Token` authentication, `Host` validation, `Origin` allowlist, and `MCP-Protocol-Version` checks.

### 2. Local Daemon & Credential Storage
- **Windows DPAPI Vault v2 (`vault.v2.json`)**: API keys and OAuth tokens are encrypted at rest using Windows DPAPI (`CryptProtectData`) with atomic file replacement.
- **Per-Install Daemon Token**: Mutating endpoints and sensitive read routes require a 256-bit per-install random token (`X-SeaVoice-Token` or `Authorization: Bearer ...`) compared in constant time.
- **DNS Rebinding & CORS Protection**: Every route validates `Host`, `Sec-Fetch-Site`, and an exact origin allowlist (never `*`).
- **SSRF Protection**: Custom provider endpoints and URL model downloads block non-HTTP(S) schemes, cloud metadata endpoints, link-local, unspecified, and broadcast targets (including IPv4-mapped IPv6 forms).
- **Privacy Mode Hard Lock**: Blocks all outbound cloud translation/ASR calls and hides environment-variable key detection; per-session voiceprint prototypes are deleted on session end by default and never written in Privacy Mode.

### 3. Supply Chain & Release Verification
- Bundled third-party runtimes (`llama-server`, Silero VAD v6.2, ONNX Runtime, WeSpeaker) are fetched from pinned commits/releases and verified with SHA-256/SHA-512 checksums (`scripts/fetch-bundled-runtimes.ps1`).
- Official portable releases ship with `SHA256SUMS.txt` and follow our code-signing scope documented in [CODE_SIGNING_POLICY.md](CODE_SIGNING_POLICY.md).
