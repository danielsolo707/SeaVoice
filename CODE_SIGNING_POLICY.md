# Code Signing Policy

This document describes the code signing policy for **SeaVoice** (`https://github.com/danielsolo707/SeaVoice`), an MIT-licensed open-source Windows live subtitle translation studio.

## Current Signing Status

SeaVoice releases through `v0.3.0` are currently distributed **unsigned** (integrity is published via `SHA256SUMS.txt` on every GitHub Release). This policy and the automated release pipeline in [`.github/workflows/release.yml`](.github/workflows/release.yml) prepare SeaVoice for free open-source code signing through the [SignPath Foundation](https://signpath.org/).

Once approved, Windows releases signed by SignPath Foundation will display **SignPath Foundation** as the verified publisher.

## Scope — Signed vs. Third-Party Files

Only SeaVoice's **own executables**, compiled directly from this repository's source code on GitHub-hosted runners, are submitted for signing:

| File | Built From | Signed by SeaVoice / SignPath? |
|---|---|---|
| `SeaVoice.exe` | `apps/desktop` (Rust + Tauri v2 + SolidJS UI) | **Yes** (when SignPath is enabled) |
| `seavoice-cli.exe` | `apps/cli` (Rust daemon, CLI & MCP server) | **Yes** (when SignPath is enabled) |
| `runtime/llama-server/*` | Pinned `ggml-org/llama.cpp` `b13710` (SHA-256 verified) | **No** (third-party upstream runtime) |
| `runtime/models/silero-vad-v6.2-F32.gguf` | Pinned `silero-vad-v6.2` (SHA-256 verified) | **No** (data/model file) |
| `runtime/diarize/onnxruntime*.dll` | Pinned `Microsoft.ML.OnnxRuntime.DirectML` `1.24.4` (SHA-512 verified) | **No** (retains upstream origin) |
| `runtime/diarize/speaker-embed.onnx` | Pinned `WeSpeaker ResNet34-LM` (SHA-256 verified) | **No** (data/model file) |
| `MSVCP140.dll`, `VCRUNTIME140*.dll` | Microsoft Visual C++ x64 Runtime | **No** (standard system/runtime library) |

Third-party binaries and model files are fetched by [`scripts/fetch-bundled-runtimes.ps1`](scripts/fetch-bundled-runtimes.ps1) with pinned cryptographic checksums and are never re-signed with SeaVoice's certificate.

## Trusted Build & Release Process

- Releases up through `v0.3.0` were packaged locally from tagged commits prior to adopting automated CI releases. Starting with `v0.3.1`, releases are built exclusively by GitHub Actions ([`.github/workflows/release.yml`](.github/workflows/release.yml)) on GitHub-hosted `windows-latest` runners from tagged commits (`v*`) after automated test gates pass.
- `transcribe.cpp` is forced to a portable, SIGILL-safe x86-64 baseline (`GGML_NATIVE=OFF`, `TRANSCRIBE_X86_CONSERVATIVE=ON`) via [`.cargo/config.toml`](.cargo/config.toml) and verified during the release workflow.
- `vulkan-1.dll` is delay-loaded on Windows MSVC Vulkan builds so `SeaVoice.exe` and `seavoice-cli.exe` start and fall back to CPU even on systems without a GPU driver installed.
- Manifest versions (`Cargo.toml`, `package.json`, `apps/desktop/src-tauri/tauri.conf.json`) must match the release tag.
- Only `SeaVoice.exe` and `seavoice-cli.exe` are uploaded to the unsigned signing artifact (`seavoice-unsigned-binaries`) and submitted via `signpath/github-action-submit-signing-request` on `v*` tag builds when `SIGNPATH_ENABLED` is `true` (manual `workflow_dispatch` never signs non-tag builds).
- Signing status is verified with `Get-AuthenticodeSignature` (`Status == Valid`); any invalid or missing signature fails the workflow.
- Every release package publishes relative-path SHA-256 checksums in `SHA256SUMS.txt` and bundles third-party runtime license notices under `runtime/licenses/`.

## Roles & Access Control

SeaVoice is currently maintained by a single maintainer:

- **Committer / Reviewer / Signing Approver:** Daniel ([`@danielsolo707`](https://github.com/danielsolo707))

All accounts with write access to the repository or signing approval privileges on SignPath must enforce Multi-Factor Authentication (MFA). Every production signing request requires explicit manual approval before the certificate is applied.

## Privacy Policy

This program will not transfer any information to other networked systems unless specifically requested by the user or the person installing or operating it.

- **Local-first by default:** Audio capture (WASAPI loopback/mic), Voice Activity Detection (`Silero VAD v6.2`), speech recognition (`transcribe.cpp`), local LLM inference (`llama-server`), and per-session speaker separation (`WeSpeaker ResNet34-LM`) run locally on the user's machine.
- **Local-only Privacy Mode & voiceprint minimization:** Locality is enforced strictly by the resolved URL (loopback only), never by provider ID alone, so remote endpoints under local IDs cannot bypass Privacy Mode. Speaker separation never records raw audio; in Privacy Mode voiceprint embeddings stay strictly in RAM (never written to SQLite), and outside Privacy Mode prototypes are deleted automatically when a session ends by default unless retention is explicitly opted in. Clear Voice Data also clears in-memory cluster state.
- **Explicit opt-in for cloud APIs:** Outbound requests to cloud translation/ASR providers occur only after the user configures a provider endpoint, API key, or OAuth account. Enabling **Privacy Mode** blocks all outbound cloud requests.
- **Local secret protection:** API keys and OAuth tokens are encrypted at rest with Windows DPAPI.
- **No telemetry:** SeaVoice does not include analytics, crash-upload beacons, or hidden network reporting.

## Verifying a Release

Download both `SeaVoice-vX.Y.Z-win64.zip` and `SHA256SUMS.txt` from the [GitHub Releases](https://github.com/danielsolo707/SeaVoice/releases) page, then verify in PowerShell:

```powershell
Get-FileHash .\SeaVoice-vX.Y.Z-win64.zip -Algorithm SHA256
Get-Content .\SHA256SUMS.txt | Select-String "SeaVoice-vX.Y.Z-win64.zip"
```

When SignPath signing is active, verify the Authenticode signature of `SeaVoice.exe` and `seavoice-cli.exe`:

```powershell
Get-AuthenticodeSignature .\SeaVoice.exe, .\seavoice-cli.exe | Format-Table Path, Status, SignerCertificate
```

## Contact & Security Reporting

Security issues, signing concerns, or revocation requests can be reported via [GitHub Security Advisories](https://github.com/danielsolo707/SeaVoice/security) or by opening an issue at `https://github.com/danielsolo707/SeaVoice/issues`.

Free code signing provided by [SignPath.io](https://signpath.io/), certificate by [SignPath Foundation](https://signpath.org/) *(pending application/approval)*.
