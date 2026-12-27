<#
.SYNOPSIS
  Package SeaVoice optimized Windows x64 portable release bundle (desktop + CLI).
#>
param(
  [string]$Version = "0.3.4",
  [ValidateSet("vulkan", "cpu")]
  [string]$Backend = "vulkan",
  [string]$RuntimeDir = "",
  [string]$SignedBinariesDir = "",
  [switch]$SkipFetchRuntimes,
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

function Assert-VersionMatch {
  param(
    [string]$Label,
    [object]$Actual,
    [string]$Expected
  )
  $actualText = if ($null -eq $Actual) { "" } else { [string]$Actual }
  if ($actualText.Trim() -ne $Expected.Trim()) {
    throw "Version mismatch: $Label is '$actualText' but expected '$Expected'."
  }
}

function Read-JsonFile {
  param([string]$Path)
  if (-not (Test-Path $Path)) {
    throw "Missing required version file: $Path"
  }
  try {
    return Get-Content -Raw -Path $Path | ConvertFrom-Json
  } catch {
    throw "Failed to parse JSON file $Path : $($_.Exception.Message)"
  }
}

# Ensure the release version is consistent across every manifest before touching artifacts.
if ([string]::IsNullOrWhiteSpace($Version)) {
  throw "Release -Version must not be empty."
}
$cargoTomlPath = Join-Path $Root "Cargo.toml"
if (-not (Test-Path $cargoTomlPath)) {
  throw "Missing required version file: $cargoTomlPath"
}
$cargoVersion = $null
$inWorkspacePackage = $false
foreach ($line in (Get-Content -Path $cargoTomlPath)) {
  if ($line -match '^\s*\[([^\]]+)\]\s*$') {
    $inWorkspacePackage = ($Matches[1].Trim() -eq "workspace.package")
    continue
  }
  if ($inWorkspacePackage -and $line -match '^\s*version\s*=\s*"([^"]+)"') {
    $cargoVersion = $Matches[1]
    break
  }
}
if ([string]::IsNullOrWhiteSpace($cargoVersion)) {
  throw "Could not read [workspace.package] version from $cargoTomlPath"
}
Assert-VersionMatch "Cargo.toml [workspace.package].version" $cargoVersion $Version

$packageJson = Read-JsonFile (Join-Path $Root "package.json")
Assert-VersionMatch "package.json version" $packageJson.version $Version

$tauriConf = Read-JsonFile (Join-Path $Root "apps\desktop\src-tauri\tauri.conf.json")
Assert-VersionMatch "apps/desktop/src-tauri/tauri.conf.json version" $tauriConf.version $Version

$serverJson = Read-JsonFile (Join-Path $Root "server.json")
Assert-VersionMatch "server.json version" $serverJson.version $Version

$DesktopExe = Join-Path $Root "target\release\seavoice-desktop.exe"
$CliExe = Join-Path $Root "target\release\seavoice.exe"
$BuildHint = if ($Backend -eq "vulkan") {
  "cargo build --release -p seavoice-cli -p seavoice-desktop --features vulkan"
} else {
  "cargo build --release -p seavoice-cli -p seavoice-desktop"
}
if ([string]::IsNullOrWhiteSpace($SignedBinariesDir) -and (-not (Test-Path $DesktopExe) -or -not (Test-Path $CliExe))) {
  throw "Release binaries missing. Run: $BuildHint"
}

if ($Backend -eq "vulkan") {
  $hasGlslc = $false
  if ($env:VULKAN_SDK -and (Test-Path (Join-Path $env:VULKAN_SDK "Bin\glslc.exe"))) {
    $hasGlslc = $true
  } elseif (Get-Command glslc.exe -ErrorAction SilentlyContinue) {
    $hasGlslc = $true
  }
  if (-not $hasGlslc) {
    Write-Warning "VULKAN_SDK/glslc.exe not detected in environment; ensure binaries were built with: $BuildHint"
  }
}

if ([string]::IsNullOrWhiteSpace($RuntimeDir)) {
  $RuntimeDir = Join-Path $Root "build-cache\runtime"
}
if (-not $SkipFetchRuntimes) {
  & (Join-Path $PSScriptRoot "fetch-bundled-runtimes.ps1") -OutDir $RuntimeDir
  if ($LASTEXITCODE -ne 0) {
    throw "fetch-bundled-runtimes.ps1 failed (exit $LASTEXITCODE)"
  }
}
$requiredRuntimeFiles = @(
  "llama-server\llama-server.exe",
  "models\silero-vad-v6.2-F32.gguf",
  "diarize\onnxruntime.dll",
  "diarize\speaker-embed.onnx"
)
foreach ($reqRel in $requiredRuntimeFiles) {
  $reqPath = Join-Path $RuntimeDir $reqRel
  if (-not (Test-Path $reqPath)) {
    throw "Missing required bundled runtime file: $reqPath (run scripts\fetch-bundled-runtimes.ps1)"
  }
}

if (-not (Test-Path $DistRoot)) {
  New-Item -ItemType Directory -Force -Path $DistRoot | Out-Null
}

# Remove bundles/zips for other versions so dist-release and SHA256SUMS describe only this release.
foreach ($item in @(Get-ChildItem -Path $DistRoot -Force -ErrorAction SilentlyContinue)) {
  if ($item.Name -match '^SeaVoice-v(.+)-win64(\.zip)?$') {
    $foundVersion = $Matches[1]
    if ($foundVersion -ne $Version) {
      if ($item.PSIsContainer) {
        Remove-Item -Recurse -Force $item.FullName
      } else {
        Remove-Item -Force $item.FullName
      }
      Write-Host "Removed stale release artifact: $($item.Name)"
    }
  }
}

if (Test-Path $BundleDir) { Remove-Item -Recurse -Force $BundleDir }
if (Test-Path $ZipPath) { Remove-Item -Force $ZipPath }
if (Test-Path $ChecksumsPath) { Remove-Item -Force $ChecksumsPath }
New-Item -ItemType Directory -Force -Path $BundleDir | Out-Null

$OutDesktop = Join-Path $BundleDir "SeaVoice.exe"
$OutCli = Join-Path $BundleDir "seavoice-cli.exe"
if (-not [string]::IsNullOrWhiteSpace($SignedBinariesDir)) {
  $SignedDesktop = Join-Path $SignedBinariesDir "SeaVoice.exe"
  $SignedCli = Join-Path $SignedBinariesDir "seavoice-cli.exe"
  if (-not (Test-Path $SignedDesktop) -or -not (Test-Path $SignedCli)) {
    throw "Pre-signed binaries missing in $SignedBinariesDir (expected SeaVoice.exe and seavoice-cli.exe)."
  }
  Copy-Item $SignedDesktop $OutDesktop -Force
  Copy-Item $SignedCli $OutCli -Force
  Write-Host "Packaged pre-signed binaries from $SignedBinariesDir"
} else {
  Copy-Item $DesktopExe $OutDesktop
  Copy-Item $CliExe $OutCli
}

# Verify backend matches PE import / delay-import table so CPU builds can never ship as Vulkan.
function Get-PeVulkanLinkMode {
  param([string]$ExePath)
  $dumpbin = Get-Command dumpbin.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
  if (-not $dumpbin) {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
      $vsPath = & $vswhere -latest -products * -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -property installationPath
      if ($vsPath) {
        $dumpbin = Get-ChildItem -Path (Join-Path $vsPath "VC\Tools\MSVC") -Recurse -Filter "dumpbin.exe" -ErrorAction SilentlyContinue |
          Where-Object { $_.FullName -match 'Hostx64\\x64\\' } |
          Select-Object -First 1 -ExpandProperty FullName
      }
    }
  }
  if (-not $dumpbin) {
    throw "dumpbin.exe not found; cannot verify PE backend linkage for $ExePath"
  }
  $out = (& $dumpbin /dependents $ExePath) -join "`n"
  $staticMatch = $false
  $delayMatch = $false
  $section = "none"
  foreach ($line in ($out -split "`r?`n")) {
    if ($line -match "delay load dependencies") { $section = "delay"; continue }
    if ($line -match "has the following dependencies") { $section = "static"; continue }
    if ($line -match "^\s*Summary\s*$") { $section = "none"; continue }
    if ($line -match "(?i)\bvulkan-1\.dll\b") {
      if ($section -eq "delay") { $delayMatch = $true }
      elseif ($section -eq "static") { $staticMatch = $true }
    }
  }
  if ($staticMatch) { return "static" }
  if ($delayMatch) { return "delay" }
  return "none"
}

foreach ($bin in @($OutDesktop, $OutCli)) {
  $vkMode = Get-PeVulkanLinkMode -ExePath $bin
  Write-Host "PE Vulkan link check for $(Split-Path -Leaf $bin): $vkMode"
  if ($Backend -eq "vulkan") {
    if ($vkMode -eq "none") {
      throw "Backend mismatch: packaging with -Backend vulkan, but $bin has no vulkan-1.dll dependency (was it built without --features vulkan?)."
    }
    if ($vkMode -eq "static") {
      throw "Startup safety gate failed: $bin statically imports vulkan-1.dll instead of delay-loading it (/DELAYLOAD:vulkan-1.dll)."
    }
  } elseif ($vkMode -ne "none") {
    throw "Backend mismatch: packaging with -Backend cpu, but $bin references vulkan-1.dll ($vkMode)."
  }
}

# Bundle pre-verified local runtimes (llama-server + Silero VAD v6.2 + diarize) next to SeaVoice.exe.
$OutRuntime = Join-Path $BundleDir "runtime"
New-Item -ItemType Directory -Force -Path $OutRuntime | Out-Null
Copy-Item -Path (Join-Path $RuntimeDir "*") -Destination $OutRuntime -Recurse -Force
$LicSrc = Join-Path $Root "docs\third-party-licenses"
$LicOut = Join-Path $OutRuntime "licenses"
if (-not (Test-Path $LicSrc)) {
  throw "Missing third-party runtime licenses directory: $LicSrc"
}
New-Item -ItemType Directory -Force -Path $LicOut | Out-Null
Copy-Item -Path (Join-Path $LicSrc "*") -Destination $LicOut -Recurse -Force
foreach ($reqLic in @("llama.cpp-MIT.txt", "onnxruntime-MIT.txt", "wespeaker-Apache-2.0.txt", "silero-vad-MIT.txt")) {
  if (-not (Test-Path (Join-Path $LicOut $reqLic))) {
    throw "Missing required bundled runtime license file: $LicOut\$reqLic"
  }
}
Write-Host "Bundled runtimes and licenses from $RuntimeDir -> $OutRuntime"

function Get-CrtDllSourceDirs {
  $roots = New-Object System.Collections.Generic.List[string]
  $programFiles86 = [Environment]::GetEnvironmentVariable("ProgramFiles(x86)")
  if ($programFiles86) {
    $vswhere = Join-Path $programFiles86 "Microsoft Visual Studio\Installer\vswhere.exe"
    if (Test-Path $vswhere) {
      try {
        $installs = & $vswhere -latest -products * -property installationPath 2>$null
        foreach ($install in @($installs)) {
          if (-not [string]::IsNullOrWhiteSpace($install)) {
            $redistRoot = Join-Path $install "VC\Redist\MSVC"
            if (Test-Path $redistRoot) { $roots.Add($redistRoot) }
          }
        }
      } catch { }
    }
  }

  $vsBases = @()
  if ($env:ProgramFiles) { $vsBases += (Join-Path $env:ProgramFiles "Microsoft Visual Studio") }
  if ($programFiles86) { $vsBases += (Join-Path $programFiles86 "Microsoft Visual Studio") }
  foreach ($vsBase in $vsBases) {
    if (-not (Test-Path $vsBase)) { continue }
    foreach ($yearDir in @(Get-ChildItem -Path $vsBase -Directory -ErrorAction SilentlyContinue)) {
      foreach ($instanceDir in @(Get-ChildItem -Path $yearDir.FullName -Directory -ErrorAction SilentlyContinue)) {
        $candidate = Join-Path $instanceDir.FullName "VC\Redist\MSVC"
        if (Test-Path $candidate) { $roots.Add($candidate) }
      }
    }
  }

  $dirs = New-Object System.Collections.Generic.List[string]
  foreach ($root in @($roots | Select-Object -Unique)) {
    foreach ($dir in @(Get-ChildItem -Path $root -Recurse -Directory -Filter "Microsoft.VC*.CRT" -ErrorAction SilentlyContinue)) {
      if ($dir.FullName -match '\\x64\\') {
        $dirs.Add($dir.FullName)
      }
    }
  }
  return @($dirs | Select-Object -Unique)
}

# Bundle the VC++ x64 runtime DLLs next to the executables so the portable zip runs on clean Windows machines.
$crtSourceDirs = @(Get-CrtDllSourceDirs | Sort-Object -Descending)
$crtDllNames = @("MSVCP140.dll", "VCRUNTIME140.dll", "VCRUNTIME140_1.dll")
foreach ($dll in $crtDllNames) {
  $sourceDll = $null
  foreach ($dir in $crtSourceDirs) {
    $candidate = Join-Path $dir $dll
    if (Test-Path $candidate) {
      $sourceDll = $candidate
      break
    }
  }
  if (-not $sourceDll -and $env:SystemRoot) {
    $sysCandidate = Join-Path (Join-Path $env:SystemRoot "System32") $dll
    if (Test-Path $sysCandidate) { $sourceDll = $sysCandidate }
  }
  if ($sourceDll) {
    Copy-Item -Path $sourceDll -Destination (Join-Path $BundleDir $dll) -Force
    Write-Host "Bundled VC++ runtime $dll"
  } else {
    Write-Warning "VC++ runtime DLL not found: $dll (bundle will rely on the system-installed runtime)"
  }
}

if (-not [string]::IsNullOrWhiteSpace($SignedBinariesDir)) {
  Write-Host "Using pre-signed SeaVoice binaries (skipping local SignThumbprint signing)."
} elseif (-not [string]::IsNullOrWhiteSpace($SignThumbprint)) {
  $signtool = Get-Command signtool.exe -ErrorAction SilentlyContinue | Select-Object -ExpandProperty Source
  if (-not $signtool) {
    $programFiles86 = [Environment]::GetEnvironmentVariable("ProgramFiles(x86)")
    $sdkRoot = if ($programFiles86) { Join-Path $programFiles86 "Windows Kits\10\bin" } else { $null }
    if ($sdkRoot -and (Test-Path $sdkRoot)) {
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
3. **Cloud Providers (341 providers / 11,957 models)**: Open **Compute & Models -> Cloud APIs** to browse the embedded models.dev v2 catalog, connect with API keys or OAuth 2.0 presets, manage multiple accounts in the Windows DPAPI Vault v2, and configure usage budgets / Privacy Mode.
4. **Local Models (Zero Prerequisites)**: Vulkan GPU acceleration, `llama-server` (direct local LLM runner without LM Studio), Silero VAD v6.2, and speaker separation (`ONNX Runtime DirectML` + `WeSpeaker ResNet34-LM`) are **pre-bundled** inside this release (`runtime/`). Open **Compute & Models** only to download optional speech/translation models.
5. **OBS Studio Subtitles**: Add `http://127.0.0.1:8787/` as a Browser Source in OBS, or scan the QR code from your phone on LAN.
6. **AI Agent MCP Integration**: Run `seavoice-cli.exe mcp --self-check` or copy the ready-made `seavoice-cli.exe mcp` JSON config from **Settings -> System & Integrations -> AI Agent MCP Server** into Claude Desktop, Cursor, VS Code, or Antigravity for strict read-only transcript search, speaker analytics, and exports.
"@ | Set-Content -Encoding UTF8 (Join-Path $BundleDir "README-QUICKSTART.md")

Compress-Archive -Path $BundleDir -DestinationPath $ZipPath -CompressionLevel Optimal

$shippedFiles = @()
$shippedFiles += @(Get-ChildItem -Path $BundleDir -Recurse -File | Sort-Object FullName | ForEach-Object { $_.FullName })
$shippedFiles += $ZipPath
$sumLines = @()
foreach ($f in $shippedFiles) {
  $h = (Get-FileHash -Path $f -Algorithm SHA256).Hash.ToLowerInvariant()
  $bundlePrefix = $BundleDir.TrimEnd('\', '/') + [System.IO.Path]::DirectorySeparatorChar
  if ($f.StartsWith($bundlePrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
    $rel = $f.Substring($bundlePrefix.Length).Replace('\', '/')
  } else {
    $rel = Split-Path -Leaf $f
  }
  $sumLines += "$h  $rel"
}
$sumLines | Set-Content -Encoding ASCII $ChecksumsPath

Write-Host ("Packaged: " + $ZipPath + " ({0:N2} MB)" -f ((Get-Item $ZipPath).Length / 1MB))
Write-Host ("Checksums: " + $ChecksumsPath)
