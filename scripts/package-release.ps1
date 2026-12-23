<#
.SYNOPSIS
  Package SeaVoice optimized Windows x64 portable release bundle (desktop + CLI).
#>
param(
  [string]$Version = "0.2.0",
  [string]$SignThumbprint = "",
  [string]$TimestampUrl = "http://timestamp.digicert.com"
)

$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$DistRoot = Join-Path $Root "dist-release"
$BundleName = "SeaVoice-v$Version-win64"
$BundleDir = Join-Path $DistRoot $BundleName
$ZipPath = Join-Path $DistRoot "$BundleName.zip"
$ChecksumsPath = Join-Path $DistRoot "SHA256SUMS.txt"

$DesktopExe = Join-Path $Root "target\release\seavoice-desktop.exe"
$CliExe = Join-Path $Root "target\release\seavoice.exe"
if (-not (Test-Path $DesktopExe) -or -not (Test-Path $CliExe)) {
  throw "Release binaries missing. Run: cargo build --release -p seavoice-cli -p seavoice-desktop"
}

if (Test-Path $BundleDir) { Remove-Item -Recurse -Force $BundleDir }
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
if (Test-Path $ChecksumsPath) { Remove-Item -Force $ChecksumsPath }
New-Item -ItemType Directory -Force -Path $BundleDir | Out-Null

$OutDesktop = Join-Path $BundleDir "SeaVoice.exe"
$OutCli = Join-Path $BundleDir "seavoice-cli.exe"
Copy-Item $DesktopExe $OutDesktop
Copy-Item $CliExe $OutCli

if (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) {
  $signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
  if (-not $signtool) {
    $sdkRoot = "${env:ProgramFiles(x86)}\Windows Kits\10\bin"
    if (Test-Path $sdkRoot) {
      $signtool = Get-ChildItem -Path $sdkRoot -Recurse -Filter signtool.exe -ErrorAction SilentlyContinue |
        Where-Object { $_.FullName -match '\\x64\\' } |
        Sort-Object FullName -Descending |
        Select-Object -First 1 -ExpandProperty FullName
    }
  }
  if (-not $signtool) {
    throw "signtool.exe not found while -SignThumbprint was specified."
  }
  foreach ($bin in @($OutDesktop, $OutCli)) {
    & $signtool sign /sha1 $SignThumbprint /fd SHA256 /tr $TimestampUrl /td SHA256 $bin
    if ($LASTEXITCODE -ne 0) {
      throw "Authenticode signing failed for $bin (exit $LASTEXITCODE)"
    }
  }
  Write-Host "Signed binaries with thumbprint $SignThumbprint"
} else {
  Write-Warning "Unsigned build (-SignThumbprint not supplied). Pass -SignThumbprint for Authenticode release signing."
}

@"
@echo off
start "" "%~dp0SeaVoice.exe"
"@ | Set-Content -Encoding ASCII (Join-Path $BundleDir "Launch-SeaVoice.bat")

@"
# SeaVoice v$Version (Windows x64 Portable Release)

## Quick Start
1. Double-click **SeaVoice.exe** (or **Launch-SeaVoice.bat**).
   - Starts the native Sea Glass desktop UI, System Tray icon, Floating Click-Through Glass Overlay, and embedded Rust Engine Daemon automatically (`http://127.0.0.1:8787`).
2. **Live Translation**: Open **Live**, pick source/target languages, and click **Start Listening**.
3. **Cloud Providers (35+)**: Open **Compute & Models -> Cloud APIs** -> store API keys encrypted at rest via Windows DPAPI Vault.
4. **Local Models**: Open **Compute & Models** to download a pinned GGUF speech model or connect LM Studio / llama-server.
5. **OBS Studio Subtitles**: Add `http://127.0.0.1:8787/` as a Browser Source in OBS, or scan the QR code from your phone on LAN.
6. **AI Agent MCP Integration**: Configure `seavoice-cli.exe mcp` in Claude Desktop, Cursor, or Antigravity for read-only BM25 transcript search.
"@ | Set-Content -Encoding UTF8 (Join-Path $BundleDir "README-QUICKSTART.md")

Compress-Archive -Path $BundleDir -DestinationPath $ZipPath -CompressionLevel Optimal

$sumLines = @()
foreach ($f in @($OutDesktop, $OutCli, $ZipPath)) {
  $h = (Get-FileHash -Path $f -Algorithm SHA256).Hash.ToLowerInvariant()
  $rel = Split-Path -Leaf $f
  $sumLines += "$h  $rel"
}
$sumLines | Set-Content -Encoding ASCII $ChecksumsPath

Write-Host ("Packaged: " + $ZipPath + " ({0:N2} MB)" -f ((Get-Item $ZipPath).Length / 1MB))
Write-Host ("Checksums: " + $ChecksumsPath)
