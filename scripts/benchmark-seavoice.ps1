<#
.SYNOPSIS
  Live SeaVoice Release Performance Benchmark (Cold Launch, Idle RAM, API Latency, Provider Catalog).
#>
$ErrorActionPreference = "Stop"
$Root = Split-Path -Parent $PSScriptRoot
$Exe = Join-Path $Root "target\release\seavoice.exe"
if (-not (Test-Path $Exe)) {
  throw "Build Release first: cargo build --release -p seavoice-cli"
}

$proc = $null
try {
  $sw = [System.Diagnostics.Stopwatch]::StartNew()
  $proc = Start-Process -FilePath $Exe -ArgumentList "serve","--addr","127.0.0.1:8797" -PassThru -WindowStyle Hidden
  for ($i = 0; $i -lt 80; $i++) {
    try {
      $h = Invoke-RestMethod "http://127.0.0.1:8797/api/health" -TimeoutSec 1
      if ($h.ok) { break }
    } catch {}
    Start-Sleep -Milliseconds 25
  }
  $sw.Stop()
  $coldLaunchMs = $sw.ElapsedMilliseconds

  Start-Sleep -Milliseconds 400
  $pInfo = Get-Process -Id $proc.Id
  $idleRamMb = [Math]::Round($pInfo.WorkingSet64 / 1MB, 2)

  $tHealth = [System.Diagnostics.Stopwatch]::StartNew()
  $null = Invoke-RestMethod "http://127.0.0.1:8797/api/health"
  $tHealth.Stop()

  $tMemory = [System.Diagnostics.Stopwatch]::StartNew()
  $null = Invoke-RestMethod "http://127.0.0.1:8797/api/system/memory"
  $tMemory.Stop()

  $tCatalog = [System.Diagnostics.Stopwatch]::StartNew()
  $null = Invoke-RestMethod "http://127.0.0.1:8797/api/catalog/status"
  $tCatalog.Stop()

  Write-Host "=== SeaVoice Release Performance Benchmark ==="
  Write-Host ("  Cold Launch to /api/health : {0} ms (Target < 500 ms)" -f $coldLaunchMs)
  Write-Host ("  Daemon Idle Working Set    : {0} MB (Target < 90 MB)" -f $idleRamMb)
  Write-Host ("  /api/health Latency        : {0} ms" -f $tHealth.ElapsedMilliseconds)
  Write-Host ("  /api/system/memory Latency : {0} ms" -f $tMemory.ElapsedMilliseconds)
  Write-Host ("  /api/catalog/status Latency: {0} ms" -f $tCatalog.ElapsedMilliseconds)
} finally {
  if ($proc -and -not $proc.HasExited) { Stop-Process -Id $proc.Id -Force -ErrorAction SilentlyContinue }
}
