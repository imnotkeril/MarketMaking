<#
.SYNOPSIS
  OPS-07 recovery: bring Docker Desktop, the recorders and the MM stack back after an outage.
.DESCRIPTION
  Idempotent, safe to run every 15 minutes. Steps:
    1. engine down -> start Docker Desktop, wait for the engine (up to -EngineTimeoutSec);
    2. start the stopped recorders (mm-record-perps, mm-record-recorder-1) with `docker start`;
    3. start the stopped containers of the main stack with `docker compose start`
       (never up/create/recreate/build, so platform, bot, bot-btc are never rebuilt or recreated);
    4. print table freshness (read-only max(ts) per recorded table) and container state;
    5. print image age: images older than their sources or siblings (OPS-09, scripts\ops\image-age.ps1, read-only).
  Never prints environment values. Never deletes anything. Supports -WhatIf (acts on nothing, only reads).
.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\ops\recover.ps1 -WhatIf
#>
[CmdletBinding(SupportsShouldProcess = $true)]
param(
  [string]$RepoRoot = '',
  [string]$DockerDesktopExe = 'C:\Program Files\Docker\Docker\Docker Desktop.exe',
  [string]$ComposeProject = 'marketmaking',
  [string[]]$Recorders = @('mm-record-perps', 'mm-record-recorder-1'),
  [int]$EngineTimeoutSec = 300,
  [switch]$SkipImageAge
)
$ErrorActionPreference = 'Continue'
if (-not $RepoRoot) {
  $here = if ($PSScriptRoot) { $PSScriptRoot } else { Split-Path -Parent $MyInvocation.MyCommand.Path }
  $RepoRoot = (Resolve-Path (Join-Path $here '..\..')).Path
}
function Log($m) { Write-Host ("{0} recover: {1}" -f (Get-Date -Format 'yyyy-MM-dd HH:mm:ss'), $m) }

function Test-Engine {
  & docker info --format '{{.ServerVersion}}' *> $null
  return ($LASTEXITCODE -eq 0)
}

# ---- 1. engine ----
$engineUp = Test-Engine
if ($engineUp) {
  Log 'engine: up'
} else {
  Log 'engine: DOWN'
  if (-not (Test-Path $DockerDesktopExe)) { Log "Docker Desktop not found at $DockerDesktopExe"; exit 2 }
  if (-not (Get-Process -Name 'Docker Desktop' -ErrorAction SilentlyContinue)) {
    if ($PSCmdlet.ShouldProcess($DockerDesktopExe, 'Start Docker Desktop')) { Start-Process -FilePath $DockerDesktopExe }
  } else {
    Log 'Docker Desktop process already running, waiting for the engine'
  }
  if ($WhatIfPreference) {
    Log "WhatIf: would wait for the engine up to ${EngineTimeoutSec}s, then start recorders and stack"
  } else {
    $deadline = (Get-Date).AddSeconds($EngineTimeoutSec)
    while (-not (Test-Engine) -and (Get-Date) -lt $deadline) { Start-Sleep -Seconds 5 }
    if (-not (Test-Engine)) { Log "engine still down after ${EngineTimeoutSec}s, giving up (next run retries)"; exit 1 }
    Log 'engine: up'
    $engineUp = $true
  }
}

# ---- 2. recorders (own compose projects; plain `docker start`, nothing is recreated) ----
if ($engineUp) {
  foreach ($name in $Recorders) {
    $state = (& docker inspect $name --format '{{.State.Status}}' 2>$null)
    if ($LASTEXITCODE -ne 0) { Log "recorder ${name}: container missing (create it once from its compose folder)"; continue }
    if ($state -eq 'running') { Log "recorder ${name}: running"; continue }
    if ($PSCmdlet.ShouldProcess($name, 'docker start')) { & docker start $name | Out-Null; Log "recorder ${name}: was $state, started" }
  }

  # ---- 3. main stack: `compose start` only starts existing stopped containers ----
  $stopped = @(& docker ps -a --filter "label=com.docker.compose.project=$ComposeProject" --filter 'status=exited' --filter 'status=created' --format '{{.Names}}')
  if ($stopped.Count -eq 0) {
    Log "stack ${ComposeProject}: nothing stopped"
  } else {
    Log ("stack {0}: stopped: {1}" -f $ComposeProject, ($stopped -join ', '))
    if ($PSCmdlet.ShouldProcess("compose project $ComposeProject", 'docker compose start')) {
      Push-Location $RepoRoot
      try {
        & docker compose -p $ComposeProject --profile mexc start 2>&1 | ForEach-Object { Log "compose: $_" }
        if ($LASTEXITCODE -ne 0) {
          Log 'compose start failed (.env missing?); falling back to docker start by name'
          foreach ($n in $stopped) { & docker start $n | Out-Null }
        }
      } finally { Pop-Location }
    }
  }

  # ---- 4. freshness (read-only; credentials are read inside the container, never printed) ----
  $db = (& docker ps --filter "label=com.docker.compose.project=$ComposeProject" --filter 'label=com.docker.compose.service=timescaledb' --filter 'status=running' --format '{{.Names}}' | Select-Object -First 1)
  if ($db) {
    $sql = "SELECT t, to_char(max_ts,'YYYY-MM-DD HH24:MI:SS') AS last_ts_utc, round(extract(epoch FROM now()-max_ts))::int AS age_s FROM (" +
      (('md_book','pf_book','mdx_book','mdx_trades','pnl_snapshots','scr_samples','st_snapshots' | ForEach-Object { "SELECT '$_' AS t, max(ts) AS max_ts FROM $_" }) -join ' UNION ALL ') +
      ") x ORDER BY t;"
    Log 'table freshness (age_s = seconds since newest row):'
    $sql | & docker exec -i $db sh -c 'psql -U "$POSTGRES_USER" -d "$POSTGRES_DB" -P pager=off -f -' 2>&1 | Write-Host
  } else {
    Log 'freshness: timescaledb container not running'
  }
  Log 'containers:'
  & docker ps -a --filter "label=com.docker.compose.project=$ComposeProject" --format 'table {{.Names}}\t{{.Status}}' | Write-Host
  & docker ps -a --filter 'name=^mm-record' --format 'table {{.Names}}\t{{.Status}}' | Write-Host

  # ---- 5. image age (OPS-09, read-only): images older than their sources or siblings; `compose start` keeps old images ----
  if (-not $SkipImageAge) {
    try {
      Log 'image age (scripts\ops\image-age.ps1; -Json for details):'
      & (Join-Path $PSScriptRoot 'image-age.ps1') -RepoRoot $RepoRoot -Brief 2>&1 | ForEach-Object { Write-Host "  $_" }
    } catch { Log "image age: check failed: $($_.Exception.Message)" }
  }
}
exit 0
