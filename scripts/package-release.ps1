<#
.SYNOPSIS
  Package SeaVoice optimized Windows x64 portable release bundle (desktop + CLI + GPU worker).
#>
param(
  [string]$Version = "0.1.0"
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$DistRoot = Join-Path $Root "dist-release"
$BundleName = "SeaVoice-v$Version-win64"
$BundleDir = Join-Path $DistRoot $BundleName
$ZipPath = Join-Path $DistRoot "$BundleName.zip"

$DesktopExe = Join-Path $Root "target\release\seavoice-desktop.exe"
$CliExe = Join-Path $Root "target\release\seavoice.exe"
if (-not (Test-Path $DesktopExe) -or -not (Test-Path $CliExe)) {
  throw "Release binaries missing. Run: cargo build --release -p seavoice-cli -p seavoice-desktop"
}

if (Test-Path $BundleDir) { Remove-Item -Recurse -Force $BundleDir }
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
New-Item -ItemType Directory -Force -Path $BundleDir | Out-Null
New-Item -ItemType Directory -Force -Path (Join-Path $BundleDir "workers\gpu-worker\seavoice_worker") | Out-Null

Copy-Item $DesktopExe (Join-Path $BundleDir "SeaVoice.exe")
Copy-Item $CliExe (Join-Path $BundleDir "seavoice-cli.exe")
Copy-Item (Join-Path $Root "workers\gpu-worker\pyproject.toml") (Join-Path $BundleDir "workers\gpu-worker\pyproject.toml")
Copy-Item (Join-Path $Root "workers\gpu-worker\seavoice_worker\*.py") (Join-Path $BundleDir "workers\gpu-worker\seavoice_worker\")

@"
@echo off
start "" "%~dp0SeaVoice.exe"
"@ | Set-Content -Encoding ASCII (Join-Path $BundleDir "Launch-SeaVoice.bat")

@"
# SeaVoice v$Version (Windows x64 Portable Release)

## Quick Start
1. Double-click **SeaVoice.exe** (or **Launch-SeaVoice.bat**).
   - Starts the native Sea Glass desktop UI, System Tray icon, Floating Click-Through Glass Overlay, and embedded Rust Engine Daemon automatically (`http://127.0.0.1:8787`).
2. **Global Dictation Anywhere**: Open **Dictate** -> click **Arm Global Hotkey (Ctrl+Alt+Space)** -> speak and paste into any active Windows app.
3. **Cloud Providers (35+)**: Open **Compute & Models -> Cloud APIs** -> store API keys encrypted at rest via Windows DPAPI Vault.
4. **Local CUDA GPU Worker & Dubbing / Lip-Sync Studio**: Open **Dubbing & Lip-Sync** or **Compute & Models -> Local** -> click **Start Local GPU Worker** (requires Python + FFmpeg).
5. **OBS Studio Subtitles**: Add `http://127.0.0.1:8787/` as a Browser Source in OBS, or scan the QR code from your phone on LAN.
6. **AI Agent MCP Integration**: Configure `seavoice-cli.exe mcp` in Claude Desktop, Cursor, or Antigravity for read-only BM25 transcript search.
"@ | Set-Content -Encoding UTF8 (Join-Path $BundleDir "README-QUICKSTART.md")

Compress-Archive -Path $BundleDir -DestinationPath $ZipPath -CompressionLevel Optimal
Write-Host ("Packaged: " + $ZipPath + " ({0:N2} MB)" -f ((Get-Item $ZipPath).Length / 1MB))
