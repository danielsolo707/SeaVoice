<#
.SYNOPSIS
  Download and SHA-256 verify pinned SeaVoice bundled runtimes into build-cache/runtime/.
  End users never run this script; package-release.ps1 copies these files next to SeaVoice.exe.
#>
param(
  [string]$OutDir = "",
  [switch]$Force
)

$ErrorActionPreference = "Stop"
$ProgressPreference = "SilentlyContinue"
$Root = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($OutDir)) {
  $OutDir = Join-Path $Root "build-cache\runtime"
}

$DownloadCache = Join-Path $Root "build-cache\downloads"
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
New-Item -ItemType Directory -Force -Path $DownloadCache | Out-Null

# Pinned release artifacts (supply-chain reproducible).
$LlamaTag = "b13710"
$LlamaZipName = "llama-b13710-bin-win-vulkan-x64.zip"
$LlamaUrl = "https://github.com/ggml-org/llama.cpp/releases/download/$LlamaTag/$LlamaZipName"
$LlamaSha256 = "0fc304dd213c509effb10065311497023d1e708f69e0a7aee3a666812d4fd0e4"

$SileroName = "silero-vad-v6.2-F32.gguf"
$SileroRev = "a9b2d61c20ae4ddf3644edb34969e8185a485448"
$SileroUrls = @(
  "https://huggingface.co/handy-computer/silero-vad-v6.2-gguf/resolve/$SileroRev/$SileroName",
  "https://hf-mirror.com/handy-computer/silero-vad-v6.2-gguf/resolve/$SileroRev/$SileroName"
)
$SileroSha256 = "0d871a800c420fdd5d1b17a3aea4296d1c39608f0ff4a9295eb76457eb1c88e6"
$SileroBytes = 1241056

$OrtDmlVer = "1.24.4"
$OrtDmlUrl = "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime.directml/$OrtDmlVer/microsoft.ml.onnxruntime.directml.$OrtDmlVer.nupkg"
$OrtDmlSha512B64 = "ZjOyv495vhfVXoTJp2utRyn8ir1TFIvCj0B9JP8QZGBXS0oFx+lY7ZCZqSdnVShQX6EtxYi2T3VOtYXcmBTV4A=="

$SpkModelName = "voxceleb_resnet34_LM.onnx"
$SpkModelUrls = @(
  "https://huggingface.co/Wespeaker/wespeaker-voxceleb-resnet34-LM/resolve/main/$SpkModelName",
  "https://hf-mirror.com/Wespeaker/wespeaker-voxceleb-resnet34-LM/resolve/main/$SpkModelName"
)
$SpkModelSha256 = "7bb2f06e9df17cdf1ef14ee8a15ab08ed28e8d0ef5054ee135741560df2ec068"
$SpkModelBytes = 26530309

function Assert-Sha256 {
  param([string]$Path, [string]$Expected)
  $actual = (Get-FileHash -Path $Path -Algorithm SHA256).Hash.ToLowerInvariant()
  if ($actual -ne $Expected.ToLowerInvariant()) {
    throw "SHA-256 mismatch for ${Path}: expected $Expected, got $actual"
  }
}

function Get-VerifiedFile {
  param([string[]]$Urls, [string]$Dest, [string]$ExpectedSha256, [long]$ExpectedBytes = 0)
  if ((Test-Path $Dest) -and -not $Force) {
    try {
      Assert-Sha256 -Path $Dest -Expected $ExpectedSha256
      if ($ExpectedBytes -le 0 -or (Get-Item $Dest).Length -eq $ExpectedBytes) {
        Write-Host "Using cached verified file: $Dest"
        return
      }
    } catch {
      Write-Warning "Cached file failed checksum, re-downloading: $Dest"
    }
  }

  $tmp = "$Dest.partial"
  $lastErr = $null
  foreach ($url in $Urls) {
    try {
      Write-Host "Downloading $url ..."
      $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
      if ($curl) {
        & $curl.Source -fSL -C - --retry 5 --retry-delay 2 --retry-all-errors --connect-timeout 20 -A "SeaVoice-Builder" -o $tmp $url
        if ($LASTEXITCODE -ne 0) { throw "curl.exe failed with exit $LASTEXITCODE" }
      } else {
        if (Test-Path $tmp) { Remove-Item -Force $tmp }
        Invoke-WebRequest -Uri $url -OutFile $tmp -UseBasicParsing -Headers @{ "User-Agent" = "SeaVoice-Builder" }
      }
      Assert-Sha256 -Path $tmp -Expected $ExpectedSha256
      if ($ExpectedBytes -gt 0 -and (Get-Item $tmp).Length -ne $ExpectedBytes) {
        throw "Size mismatch: got $((Get-Item $tmp).Length), expected $ExpectedBytes"
      }
      Move-Item -Force $tmp $Dest
      return
    } catch {
      $lastErr = $_
      Write-Warning "Mirror failed ($url): $($_.Exception.Message)"
    }
  }
  throw "Failed to fetch verified file ${Dest}: $lastErr"
}

# 1. Silero VAD v6.2 (1.2 MB) -> runtime/models/silero-vad-v6.2-F32.gguf
$ModelsOut = Join-Path $OutDir "models"
New-Item -ItemType Directory -Force -Path $ModelsOut | Out-Null
$SileroDest = Join-Path $ModelsOut $SileroName
Get-VerifiedFile -Urls $SileroUrls -Dest $SileroDest -ExpectedSha256 $SileroSha256 -ExpectedBytes $SileroBytes
Write-Host "Verified Silero VAD: $SileroDest"

function Write-DirShaManifest {
  param([string]$Dir, [string]$ManifestPath)
  $lines = Get-ChildItem -Path $Dir -File | Where-Object { $_.Name -ne (Split-Path -Leaf $ManifestPath) } | Sort-Object Name | ForEach-Object {
    $h = (Get-FileHash -Path $_.FullName -Algorithm SHA256).Hash.ToLowerInvariant()
    "$h  $($_.Name)"
  }
  $lines | Set-Content -Encoding ASCII -Path $ManifestPath
}

function Test-DirShaManifest {
  param([string]$Dir, [string]$ManifestPath)
  if (-not (Test-Path $ManifestPath)) { return $false }
  $lines = @(Get-Content -Path $ManifestPath | Where-Object { -not [string]::IsNullOrWhiteSpace($_) })
  if ($lines.Count -eq 0) { return $false }
  foreach ($line in $lines) {
    if ($line -notmatch '^([0-9a-f]{64})  (.+)$') { return $false }
    $expected = $Matches[1]
    $file = Join-Path $Dir $Matches[2]
    if (-not (Test-Path $file)) { return $false }
    $actual = (Get-FileHash -Path $file -Algorithm SHA256).Hash.ToLowerInvariant()
    if ($actual -ne $expected) {
      Write-Warning "Cached runtime SHA-256 mismatch for $file (expected $expected, got $actual)"
      return $false
    }
  }
  return $true
}

# 2. llama-server (Windows Vulkan + CPU GGML backends) -> runtime/llama-server/
$LlamaOut = Join-Path $OutDir "llama-server"
$LlamaExe = Join-Path $LlamaOut "llama-server.exe"
$LlamaStamp = Join-Path $LlamaOut ".runtime-version"
$LlamaManifest = Join-Path $LlamaOut ".sha256sums"
$llamaCacheValid = (Test-Path $LlamaExe) -and (Test-Path $LlamaStamp) -and ((Get-Content -Raw $LlamaStamp).Trim() -eq $LlamaTag) -and (Test-DirShaManifest -Dir $LlamaOut -ManifestPath $LlamaManifest)
$needLlama = $Force -or -not $llamaCacheValid

if ($needLlama) {
  $LlamaZip = Join-Path $DownloadCache $LlamaZipName
  Get-VerifiedFile -Urls @($LlamaUrl) -Dest $LlamaZip -ExpectedSha256 $LlamaSha256

  $ExtractTmp = Join-Path $DownloadCache "llama-extract-tmp"
  if (Test-Path $ExtractTmp) { Remove-Item -Recurse -Force $ExtractTmp }
  New-Item -ItemType Directory -Force -Path $ExtractTmp | Out-Null
  Expand-Archive -Path $LlamaZip -DestinationPath $ExtractTmp -Force

  $foundExe = Get-ChildItem -Path $ExtractTmp -Recurse -Filter "llama-server.exe" | Select-Object -First 1
  if (-not $foundExe) {
    throw "llama-server.exe not found inside $LlamaZipName"
  }

  if (Test-Path $LlamaOut) { Remove-Item -Recurse -Force $LlamaOut }
  New-Item -ItemType Directory -Force -Path $LlamaOut | Out-Null

  # Copy only llama-server.exe and runtime DLLs (plus license files) to keep the portable zip lean.
  $srcDir = $foundExe.Directory.FullName
  Copy-Item -Path $foundExe.FullName -Destination $LlamaExe -Force
  Get-ChildItem -Path $srcDir -File | Where-Object {
    $_.Extension -in @(".dll") -or $_.Name -match "^(LICENSE|NOTICE|README)"
  } | ForEach-Object {
    Copy-Item -Path $_.FullName -Destination (Join-Path $LlamaOut $_.Name) -Force
  }
  Set-Content -Encoding ASCII -NoNewline -Path $LlamaStamp -Value $LlamaTag
  Write-DirShaManifest -Dir $LlamaOut -ManifestPath $LlamaManifest
  Remove-Item -Recurse -Force $ExtractTmp

  # Smoke-test the extracted binary immediately (`--version` writes to stderr on llama.cpp).
  $prevEap = $ErrorActionPreference
  $ErrorActionPreference = "Continue"
  $ver = & $LlamaExe --version 2>&1 | Select-Object -First 2
  $exitCode = $LASTEXITCODE
  $ErrorActionPreference = $prevEap
  if ($exitCode -ne 0) {
    throw "Smoke test failed for $LlamaExe (exit $exitCode): $ver"
  }
  Write-Host "Verified llama-server ($LlamaTag): $ver"
} else {
  Write-Host "Using cached bundled llama-server ($LlamaTag): $LlamaExe"
}

# 3. Speaker Diarization (WeSpeaker ResNet34-LM + ONNX Runtime DirectML/CPU) -> runtime/diarize/
$DiarizeOut = Join-Path $OutDir "diarize"
New-Item -ItemType Directory -Force -Path $DiarizeOut | Out-Null

$SpkDest = Join-Path $DiarizeOut "speaker-embed.onnx"
Get-VerifiedFile -Urls $SpkModelUrls -Dest $SpkDest -ExpectedSha256 $SpkModelSha256 -ExpectedBytes $SpkModelBytes
Write-Host "Verified WeSpeaker ResNet34-LM: $SpkDest"

$OrtDll = Join-Path $DiarizeOut "onnxruntime.dll"
$OrtStamp = Join-Path $DiarizeOut ".ort-version"
$OrtManifest = Join-Path $DiarizeOut ".ort-sha256sums"
$ortCacheValid = (Test-Path $OrtDll) -and (Test-Path $OrtStamp) -and ((Get-Content -Raw $OrtStamp).Trim() -eq $OrtDmlVer) -and (Test-DirShaManifest -Dir $DiarizeOut -ManifestPath $OrtManifest)
$needOrt = $Force -or -not $ortCacheValid
if ($needOrt) {
  $OrtNupkg = Join-Path $DownloadCache "ort-directml-$OrtDmlVer.zip"
  $expectedSha512B64 = $OrtDmlSha512B64
  if ($Force -or -not (Test-Path $OrtNupkg)) {
    Write-Host "Downloading $OrtDmlUrl ..."
    $curl = Get-Command curl.exe -ErrorAction SilentlyContinue
    if ($curl) {
      & $curl.Source -fSL -C - --retry 5 --retry-delay 2 --retry-all-errors --connect-timeout 20 -A "SeaVoice-Builder" -o "$OrtNupkg.partial" $OrtDmlUrl
      if ($LASTEXITCODE -ne 0) { throw "curl.exe failed for ORT DirectML ($LASTEXITCODE)" }
    } else {
      Invoke-WebRequest -Uri $OrtDmlUrl -OutFile "$OrtNupkg.partial" -UseBasicParsing -Headers @{ "User-Agent" = "SeaVoice-Builder" }
    }
    Move-Item -Force "$OrtNupkg.partial" $OrtNupkg
  }
  $sha512 = [System.Security.Cryptography.SHA512]::Create()
  $stream = [System.IO.File]::OpenRead($OrtNupkg)
  try {
    $actualB64 = [Convert]::ToBase64String($sha512.ComputeHash($stream))
  } finally {
    $stream.Dispose()
    $sha512.Dispose()
  }
  if ($actualB64 -ne $expectedSha512B64) {
    Remove-Item -Force $OrtNupkg -ErrorAction SilentlyContinue
    throw "SHA-512 mismatch for Microsoft.ML.OnnxRuntime.DirectML $OrtDmlVer"
  }

  $OrtTmp = Join-Path $DownloadCache "ort-extract-tmp"
  if (Test-Path $OrtTmp) { Remove-Item -Recurse -Force $OrtTmp }
  Expand-Archive -Path $OrtNupkg -DestinationPath $OrtTmp -Force
  $nativeDir = Join-Path $OrtTmp "runtimes\win-x64\native"
  if (-not (Test-Path (Join-Path $nativeDir "onnxruntime.dll"))) {
    throw "onnxruntime.dll not found inside ORT DirectML package"
  }
  Get-ChildItem -Path $nativeDir -Filter "*.dll" | ForEach-Object {
    Copy-Item -Path $_.FullName -Destination (Join-Path $DiarizeOut $_.Name) -Force
  }
  Set-Content -Encoding ASCII -NoNewline -Path $OrtStamp -Value $OrtDmlVer
  Write-DirShaManifest -Dir $DiarizeOut -ManifestPath $OrtManifest
  Remove-Item -Recurse -Force $OrtTmp
  Write-Host "Verified ONNX Runtime DirectML ($OrtDmlVer): $OrtDll"
} else {
  Write-Host "Using cached ONNX Runtime DirectML ($OrtDmlVer): $OrtDll"
}

$totalBytes = (Get-ChildItem -Path $OutDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
Write-Host ("Bundled runtime root ready: {0} ({1:N2} MB)" -f $OutDir, ($totalBytes / 1MB))
