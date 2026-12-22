<#
.SYNOPSIS
  OPS-09 image age: is each compose service's image older than the sources it was built from, or than its siblings?
.DESCRIPTION
  Background (OPS-08): `bot-btc` ran an image from 2026-12-07 for two weeks while `bot` and `platform` were rebuilt, and silently
  lost persistence. Nothing flagged a service on a build older than its siblings. This script does.

  For every service in docker-compose.yml and deploy/docker-compose.*.yml it shows
    - the creation time of the service's image (tag `<project>-<service>:latest`, or the `image:` name);
    - the creation time of the image its container really runs (it differs when the tag was rebuilt but the container not recreated);
    - the newest commit (first-parent, on -Rev) touching the build sources: the Dockerfile, .dockerignore and every path the Dockerfile
      COPYs from the build context. A COPY source that the service bind-mounts over (`./config:/app/config`) is not a source:
      editing it needs a restart, not a rebuild.
  and flags (problems, counted):
    STALE_SOURCE          image (the running one when there is a container) is older than the newest commit on its sources
    OLDER_THAN_SIBLING    image is more than -ThresholdHours older than the newest image built from the same Dockerfile + context
    RUNNING_BEHIND_IMAGE  a container runs an older image than the current tag (rebuilt, never recreated; `compose start` keeps it)
  and notes (information, not counted): NO_IMAGE (tag absent: never built here), NO_GIT.
  Pulled images (timescaledb, redis, ...) are listed in JSON with their created time and not compared. Services that only reference a
  locally built image (the mm-ab variants: `image: marketmaking-bot:latest`) are compared against the service that builds it.

  Read only: it runs `docker info`, `docker ps -a`, `docker container inspect --format`, `docker image inspect --format` with fixed
  field lists and `git log`. It never builds, starts, stops or recreates anything, never reads container environment, never runs
  `docker compose config`; the compose files are read as plain text by a small YAML-subset reader (anchors and `<<` merges included).
  Build contexts are taken relative to the repository root (the deploy files are run with `--project-directory .`).
  Works on Windows PowerShell 5.1 and PowerShell 7.
.PARAMETER Json
  Print one JSON document (and nothing else) instead of the table.
.PARAMETER Brief
  Print only the flagged services (used by recover.ps1).
.PARAMETER Strict
  Exit 1 when any service has a problem flag (default exit 0).
.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\ops\image-age.ps1
.EXAMPLE
  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\ops\image-age.ps1 -Json
.NOTES
  Tests: Invoke-Pester scripts\tests\image-age.Tests.ps1
#>
[CmdletBinding()]
param(
  [string]$RepoRoot = '',
  [string[]]$ComposeFile = @(),
  [string]$DefaultProject = 'marketmaking',
  [int]$ThresholdHours = 24,
  [string]$Rev = 'HEAD',
  [switch]$Json,
  [switch]$Brief,
  [switch]$Strict
)

# ---------------------------------------------------------------- YAML subset (compose files)
function Remove-YamlComment {
  param([string]$Line)
  $q = ''
  for ($i = 0; $i -lt $Line.Length; $i++) {
    $c = $Line[$i]
    if ($q -eq '"') { if ($c -eq '\') { $i++ } elseif ($c -eq '"') { $q = '' }; continue }
    if ($q -eq "'") { if ($c -eq "'") { $q = '' }; continue }
    if ($c -eq '"' -or $c -eq "'") { $q = [string]$c; continue }
    if ($c -eq '#' -and ($i -eq 0 -or $Line[$i - 1] -eq ' ' -or $Line[$i - 1] -eq "`t")) { return $Line.Substring(0, $i).TrimEnd() }
  }
  return $Line.TrimEnd()
}

function Copy-YamlNode {
  param($Node)
  if ($Node -is [System.Collections.IDictionary]) {
    $d = [ordered]@{}
    foreach ($k in $Node.Keys) { $d[$k] = Copy-YamlNode $Node[$k] }
    return $d
  }
  if ($Node -is [System.Collections.IList]) {
    $l = New-Object System.Collections.ArrayList
    foreach ($x in $Node) { [void]$l.Add((Copy-YamlNode $x)) }
    return , $l
  }
  return $Node
}

function ConvertFrom-YamlScalar {
  param([string]$Text)
  $t = $Text.Trim()
  if ($t.Length -ge 2 -and (($t[0] -eq '"' -and $t[$t.Length - 1] -eq '"') -or ($t[0] -eq "'" -and $t[$t.Length - 1] -eq "'"))) { return $t.Substring(1, $t.Length - 2) }
  return $t
}

# Subset of YAML used by compose files: nested mappings, lists of scalars (list items are kept as raw text), flow values kept
# as raw strings, `&anchor` / `*alias` / `<<: *alias` merges, block scalars skipped. Enough for services/image/build/volumes.
function ConvertFrom-ComposeText {
  param([string[]]$Lines)
  $root = [ordered]@{}
  $anchors = @{}
  $frames = New-Object System.Collections.ArrayList
  [void]$frames.Add(@{ Indent = 0; Node = $root })
  $pending = $null
  $skipIndent = -1
  foreach ($raw in $Lines) {
    $line = Remove-YamlComment $raw
    if ($line.Trim() -eq '') { continue }
    $indent = $line.Length - $line.TrimStart(' ').Length
    if ($skipIndent -ge 0) { if ($indent -gt $skipIndent) { continue } else { $skipIndent = -1 } }
    $text = $line.Trim()
    $isItem = ($text -eq '-' -or $text.StartsWith('- '))
    if ($pending) {
      if ($isItem -and $indent -ge $pending.Indent) {
        $node = New-Object System.Collections.ArrayList
      } elseif ($indent -gt $pending.Indent) {
        $node = [ordered]@{}
      } else {
        $node = $null
      }
      if ($null -ne $node) {
        $pending.Owner[$pending.Key] = $node
        if ($pending.Anchor) { $anchors[$pending.Anchor] = $node }
        [void]$frames.Add(@{ Indent = $indent; Node = $node })
      } else {
        $pending.Owner[$pending.Key] = ''
      }
      $pending = $null
    }
    while ($frames.Count -gt 1 -and $frames[$frames.Count - 1].Indent -gt $indent) { $frames.RemoveAt($frames.Count - 1) }
    $top = $frames[$frames.Count - 1].Node
    if ($isItem) {
      if ($top -is [System.Collections.IList]) { [void]$top.Add((ConvertFrom-YamlScalar ($text.Substring(1)))) }
      continue
    }
    if ($text -notmatch '^(?<k>"[^"]*"|''[^'']*''|[^\s"''][^:]*?)\s*:(?:\s+(?<v>.*))?$') { continue }
    if ($top -isnot [System.Collections.IDictionary]) { continue }
    $key = ConvertFrom-YamlScalar $Matches['k']
    $val = if ($Matches['v']) { $Matches['v'].Trim() } else { '' }
    $anchor = $null
    if ($val -match '^&(?<a>\S+)\s*(?<rest>.*)$') { $anchor = $Matches['a']; $val = $Matches['rest'].Trim() }
    if ($key -eq '<<' -and $val -match '^\*(?<n>\S+)$') {
      $src = $anchors[$Matches['n']]
      if ($src -is [System.Collections.IDictionary]) { foreach ($k2 in $src.Keys) { if (-not $top.Contains($k2)) { $top[$k2] = Copy-YamlNode $src[$k2] } } }
      continue
    }
    if ($val -eq '') { $pending = @{ Owner = $top; Key = $key; Indent = $indent; Anchor = $anchor }; continue }
    if ($val -match '^\*(?<n>\S+)$') { $top[$key] = Copy-YamlNode $anchors[$Matches['n']]; continue }
    if ($val -match '^[|>][+-]?\d*$') { $top[$key] = ''; $skipIndent = $indent; continue }
    $top[$key] = ConvertFrom-YamlScalar $val
    if ($anchor) { $anchors[$anchor] = $top[$key] }
  }
  if ($pending) { $pending.Owner[$pending.Key] = '' }
  return $root
}

# ---------------------------------------------------------------- compose services
function Resolve-EnvDefault {
  param([string]$Text)
  return [regex]::Replace($Text, '\$\{([A-Za-z_][A-Za-z0-9_]*)(?::?-([^}]*))?\}', { param($m) if ($m.Groups[2].Success) { $m.Groups[2].Value } else { $m.Value } })
}

function Add-DefaultTag {
  param([string]$Ref)
  $r = $Ref.Trim().ToLowerInvariant()
  $last = $r.Substring($r.LastIndexOf('/') + 1)
  if ($r.Contains('@') -or $last.Contains(':')) { return $r }
  return "${r}:latest"
}

function ConvertTo-RepoRelative {
  param([string]$RepoRoot, [string]$Path)
  $root = [System.IO.Path]::GetFullPath($RepoRoot).TrimEnd('\', '/')
  $full = [System.IO.Path]::GetFullPath($Path).TrimEnd('\', '/')
  if ($full -eq $root) { return '.' }
  if ($full.StartsWith($root + [System.IO.Path]::DirectorySeparatorChar, [System.StringComparison]::OrdinalIgnoreCase)) { return $full.Substring($root.Length + 1).Replace('\', '/') }
  return $null
}

function Join-RepoPath {
  param([string]$Base, [string]$Rel)
  if ($Rel -eq '.' -or $Rel -eq '') { return $Base }
  if ($Base -eq '.' -or $Base -eq '') { return $Rel }
  return "$Base/$Rel"
}

# Context-relative sources of a Dockerfile: COPY/ADD sources that do not come from another build stage.
function Get-DockerfileSources {
  param([string[]]$Lines)
  $joined = New-Object System.Collections.ArrayList
  $buf = ''
  foreach ($l in $Lines) {
    $t = $l.TrimEnd()
    if ($buf -eq '' -and $t.TrimStart().StartsWith('#')) { continue }
    if ($t.EndsWith('\')) { $buf += $t.Substring(0, $t.Length - 1) + ' '; continue }
    [void]$joined.Add(($buf + $t).Trim())
    $buf = ''
  }
  if ($buf.Trim()) { [void]$joined.Add($buf.Trim()) }
  $out = New-Object System.Collections.ArrayList
  foreach ($line in $joined) {
    if ($line -notmatch '^(?i:COPY|ADD)\s+(?<rest>.+)$') { continue }
    $rest = $Matches['rest'].Trim()
    $other = $false
    while ($rest -match '^--(?<f>[A-Za-z-]+)(?:=\S*)?\s+(?<tail>.*)$') {
      if ($Matches['f'] -eq 'from') { $other = $true }
      $rest = $Matches['tail']
    }
    if ($other) { continue }
    $parts = if ($rest.StartsWith('[')) { @($rest | ConvertFrom-Json) } else { @($rest -split '\s+') }
    if ($parts.Count -lt 2) { continue }
    foreach ($s in $parts[0..($parts.Count - 2)]) {
      $p = ([string]$s).Trim('"', "'").Replace('\', '/')
      if ($p -match '^[A-Za-z][A-Za-z0-9+.-]*://' -or $p.StartsWith('<<') -or $p -eq '') { continue }
      while ($p.StartsWith('./')) { $p = $p.Substring(2) }
      $p = $p.TrimEnd('/')
      if ($p -eq '') { $p = '.' }
      if (-not $out.Contains($p)) { [void]$out.Add($p) }
    }
  }
  return , @($out)
}

function Get-ComposeServices {
  param([string]$Path, [string]$RepoRoot, [string]$DefaultProject = 'marketmaking', [string[]]$DockerfileLinesOverride = $null)
  $doc = ConvertFrom-ComposeText (Get-Content -LiteralPath $Path)
  $project = $DefaultProject
  if ($doc.Contains('name') -and $doc['name']) { $project = [string]$doc['name'] }
  $project = ($project.ToLowerInvariant() -replace '[^a-z0-9_-]', '')
  $fileRel = ConvertTo-RepoRelative $RepoRoot $Path
  $result = New-Object System.Collections.ArrayList
  if (-not $doc.Contains('services') -or $doc['services'] -isnot [System.Collections.IDictionary]) { return , @() }
  foreach ($name in $doc['services'].Keys) {
    $s = $doc['services'][$name]
    if ($s -isnot [System.Collections.IDictionary]) { continue }
    $image = $null
    if ($s.Contains('image') -and $s['image']) { $image = Add-DefaultTag (Resolve-EnvDefault ([string]$s['image'])) }
    $ctxRel = $null; $dockerfile = $null; $sources = @(); $dockerfileFound = $false
    $mounts = @()
    if ($s.Contains('volumes') -and $s['volumes'] -is [System.Collections.IList]) {
      foreach ($v in $s['volumes']) { if ([string]$v -match '^\./(?<h>[^:]+?)/?:') { $mounts += $Matches['h'] } }
    }
    if ($s.Contains('build') -and $s['build']) {
      $b = $s['build']
      $ctx = '.'; $df = 'Dockerfile'
      if ($b -is [System.Collections.IDictionary]) {
        if ($b.Contains('context') -and $b['context']) { $ctx = [string]$b['context'] }
        if ($b.Contains('dockerfile') -and $b['dockerfile']) { $df = [string]$b['dockerfile'] }
      } else { $ctx = [string]$b }
      $ctxAbs = Join-Path $RepoRoot $ctx
      $ctxRel = ConvertTo-RepoRelative $RepoRoot $ctxAbs
      $dockerfile = $df.Replace('\', '/')
      if ($null -ne $ctxRel) {
        $dfPath = Join-Path $ctxAbs $df
        $lines = $DockerfileLinesOverride
        if ($null -eq $lines -and (Test-Path -LiteralPath $dfPath)) { $lines = Get-Content -LiteralPath $dfPath }
        $set = New-Object System.Collections.ArrayList
        if ($null -ne $lines) {
          $dockerfileFound = $true
          foreach ($src in (Get-DockerfileSources $lines)) {
            $rel = Join-RepoPath $ctxRel $src
            $shadowed = $false
            foreach ($m in $mounts) { if ($rel -eq $m -or $rel.StartsWith($m + '/')) { $shadowed = $true } }
            if (-not $shadowed -and -not $set.Contains($rel)) { [void]$set.Add($rel) }
          }
        } else {
          [void]$set.Add($ctxRel)
        }
        foreach ($extra in @((Join-RepoPath $ctxRel $dockerfile), (Join-RepoPath $ctxRel '.dockerignore'))) { if (-not $set.Contains($extra)) { [void]$set.Add($extra) } }
        $sources = @($set)
      }
      if (-not $image) { $image = Add-DefaultTag "$project-$name" }
    }
    if (-not $image) { continue }
    [void]$result.Add([pscustomobject]@{
        Service = [string]$name; Project = $project; File = $fileRel; Image = $image; HasBuild = ($null -ne $dockerfile)
        Context = $ctxRel; Dockerfile = $dockerfile; Sources = $sources; Mounts = $mounts; DockerfileFound = $dockerfileFound
      })
  }
  return , @($result)
}

# ---------------------------------------------------------------- docker (read only) and git
function ConvertTo-UtcTime {
  param([string]$Text)
  $t = ($Text.Trim() -replace '(\.\d{1,7})\d*', '$1')
  try { return [System.DateTimeOffset]::Parse($t, [System.Globalization.CultureInfo]::InvariantCulture, [System.Globalization.DateTimeStyles]::AssumeUniversal).ToUniversalTime() } catch { return $null }
}

function New-DockerRunner {
  return {
    param([string[]]$DockerArgs)
    try { $o = & docker @DockerArgs 2>$null; $code = $LASTEXITCODE } catch { $o = @(); $code = 127 }
    [pscustomobject]@{ Code = $code; Out = @($o) }
  }
}

function Get-DockerState {
  param([scriptblock]$Docker, [string[]]$Refs)
  $state = @{ Engine = $false; Images = @{}; Containers = @() }
  $info = & $Docker @('info', '--format', '{{.ServerVersion}}')
  if ($info.Code -ne 0 -or @($info.Out).Count -eq 0) { return $state }
  $state.Engine = $true
  $ps = & $Docker @('ps', '-a', '--format', '{{.ID}}|{{.Names}}|{{.State}}|{{.Labels}}')
  $found = New-Object System.Collections.ArrayList
  foreach ($l in @($ps.Out)) {
    $f = ([string]$l).Split('|', 4)
    if ($f.Count -lt 4) { continue }
    if ($f[3] -notmatch 'com\.docker\.compose\.project=(?<p>[^,]+)') { continue }
    $proj = $Matches['p']
    if ($f[3] -notmatch 'com\.docker\.compose\.service=(?<s>[^,]+)') { continue }
    [void]$found.Add([pscustomobject]@{ ShortId = $f[0]; Name = $f[1]; State = $f[2]; Project = $proj; Service = $Matches['s']; ImageId = $null })
  }
  if ($found.Count -gt 0) {
    $ins = & $Docker (@('container', 'inspect', '--format', '{{.Id}}|{{.Image}}') + @($found | ForEach-Object { $_.ShortId }))
    foreach ($l in @($ins.Out)) {
      $f = ([string]$l).Split('|')
      if ($f.Count -lt 2) { continue }
      foreach ($c in $found) { if ($f[0].StartsWith($c.ShortId)) { $c.ImageId = $f[1] } }
    }
  }
  $state.Containers = @($found)
  $want = New-Object System.Collections.ArrayList
  foreach ($r in @($Refs) + @($found | ForEach-Object { $_.ImageId })) { if ($r -and -not $want.Contains($r)) { [void]$want.Add($r) } }
  if ($want.Count -gt 0) {
    $im = & $Docker (@('image', 'inspect', '--format', '{{.Id}}|{{.Created}}|{{range .RepoTags}}{{.}};{{end}}') + @($want))
    foreach ($l in @($im.Out)) {
      $f = ([string]$l).Split('|', 3)
      if ($f.Count -lt 3) { continue }
      $created = ConvertTo-UtcTime $f[1]
      if ($null -eq $created) { continue }
      $rec = @{ Id = $f[0]; Created = $created }
      $state.Images[$f[0].ToLowerInvariant()] = $rec
      foreach ($t in ($f[2] -split ';')) { if ($t) { $state.Images[$t.ToLowerInvariant()] = $rec } }
    }
  }
  return $state
}

function New-GitCommitLookup {
  param([string]$RepoRoot, [string]$Rev = 'HEAD')
  return {
    param([string[]]$Paths)
    try {
      $o = & git -C $RepoRoot log -1 --first-parent '--format=%H%x09%cI%x09%s' $Rev -- @Paths 2>$null
      if ($LASTEXITCODE -ne 0 -or -not $o) { return $null }
      $f = ([string](@($o)[0])).Split("`t", 3)
      if ($f.Count -lt 3) { return $null }
      return [pscustomobject]@{ Sha = $f[0]; Time = (ConvertTo-UtcTime $f[1]); Subject = $f[2] }
    } catch { return $null }
  }.GetNewClosure()
}

# ---------------------------------------------------------------- report
function Format-Span {
  param([double]$Hours)
  if ([math]::Abs($Hours) -ge 48) { return ('{0:N1} d' -f ($Hours / 24)) }
  return ('{0:N1} h' -f $Hours)
}

function Format-Utc {
  param($Time, [string]$Pattern = 'yyyy-MM-ddTHH:mm:ssZ')
  if ($null -eq $Time) { return $null }
  return $Time.UtcDateTime.ToString($Pattern, [System.Globalization.CultureInfo]::InvariantCulture)
}

function New-ImageAgeReport {
  param(
    [object[]]$Services,
    [hashtable]$DockerState,
    [scriptblock]$CommitLookup,
    [int]$ThresholdHours = 24,
    [string]$Rev = 'HEAD',
    [string]$RepoRoot = '',
    [System.DateTimeOffset]$Now = [System.DateTimeOffset]::UtcNow
  )
  $built = @{}
  foreach ($s in $Services) { if ($s.HasBuild) { $built[$s.Image] = $s } }
  $commitCache = @{}
  $rows = New-Object System.Collections.ArrayList
  foreach ($s in $Services) {
    $kind = if ($s.HasBuild) { 'built' } elseif ($built.ContainsKey($s.Image)) { 'shared' } else { 'pulled' }
    $producer = if ($kind -eq 'built') { $s } elseif ($kind -eq 'shared') { $built[$s.Image] } else { $null }
    $img = $DockerState.Images[$s.Image]
    $mine = @($DockerState.Containers | Where-Object { $_.Project -eq $s.Project -and $_.Service -eq $s.Service })
    $runCreated = $null; $runId = $null
    foreach ($c in $mine) {
      $ci = if ($c.ImageId) { $DockerState.Images[([string]$c.ImageId).ToLowerInvariant()] } else { $null }
      if ($ci -and ($null -eq $runCreated -or $ci.Created -lt $runCreated)) { $runCreated = $ci.Created; $runId = $ci.Id }
    }
    $newest = $null
    if ($producer -and $producer.Sources.Count -gt 0) {
      $key = ($producer.Sources -join '|')
      if (-not $commitCache.ContainsKey($key)) { $commitCache[$key] = (& $CommitLookup ([string[]]$producer.Sources)) }
      $newest = $commitCache[$key]
    }
    [void]$rows.Add([pscustomobject]@{
        Svc = $s; Kind = $kind; Producer = $producer; Image = $img; Mine = $mine; RunCreated = $runCreated; RunId = $runId
        Created = $(if ($img) { $img.Created } else { $null }); Newest = $newest; Flags = (New-Object System.Collections.ArrayList)
      })
  }
  $builtRows = @($rows | Where-Object { $_.Kind -eq 'built' })
  foreach ($r in $rows) {
    if ($r.Kind -eq 'pulled') { continue }
    $s = $r.Svc
    $eff = if ($r.RunCreated) { $r.RunCreated } else { $r.Created }
    if (-not $r.Image -and -not $r.RunCreated) {
      if ($DockerState.Engine) { [void]$r.Flags.Add(@{ Code = 'NO_IMAGE'; Problem = $false; Message = "image $($s.Image) not found (never built here, or removed)" }) }
      continue
    }
    if ($r.Producer -and $r.Producer.Sources.Count -gt 0 -and $null -eq $r.Newest) {
      [void]$r.Flags.Add(@{ Code = 'NO_GIT'; Problem = $false; Message = 'no commit found for the build sources (git missing, shallow clone or path not tracked)' })
    }
    if ($eff -and $r.Newest -and $r.Newest.Time -and $eff -lt $r.Newest.Time) {
      $d = Format-Span (($r.Newest.Time - $eff).TotalHours)
      [void]$r.Flags.Add(@{ Code = 'STALE_SOURCE'; Problem = $true; Message = "image is $d older than the newest source commit $($r.Newest.Sha.Substring(0, 7)) ($(Format-Utc $r.Newest.Time 'yyyy-MM-dd HH:mm')Z)" })
    }
    if ($r.Kind -eq 'built' -and $eff) {
      $key = "$($s.Context)|$($s.Dockerfile)"
      $sib = @($builtRows | Where-Object { $_ -ne $r -and "$($_.Svc.Context)|$($_.Svc.Dockerfile)" -eq $key -and $_.Created } | Sort-Object { $_.Created } -Descending)
      if ($sib.Count -gt 0) {
        $gap = ($sib[0].Created - $eff).TotalHours
        if ($gap -gt $ThresholdHours) {
          [void]$r.Flags.Add(@{ Code = 'OLDER_THAN_SIBLING'; Problem = $true; Message = "image is $(Format-Span $gap) older than $($sib[0].Svc.Service) (same Dockerfile, built $(Format-Utc $sib[0].Created 'yyyy-MM-dd HH:mm')Z)" })
        }
      }
    }
    if ($r.Image -and $r.RunCreated -and $r.RunId -ne $r.Image.Id -and $r.RunCreated -lt $r.Created) {
      [void]$r.Flags.Add(@{ Code = 'RUNNING_BEHIND_IMAGE'; Problem = $true; Message = "container runs an image $(Format-Span (($r.Created - $r.RunCreated).TotalHours)) older than the current tag (rebuilt, not recreated)" })
    }
  }
  $services = New-Object System.Collections.ArrayList
  foreach ($r in $rows) {
    $s = $r.Svc
    $flags = @($r.Flags | ForEach-Object { [ordered]@{ code = $_.Code; problem = $_.Problem; message = $_.Message } })
    [void]$services.Add([ordered]@{
        service = $s.Service; project = $s.Project; file = $s.File; kind = $r.Kind; image = $s.Image
        producer = $(if ($r.Kind -eq 'shared') { $r.Producer.Service } else { $null })
        buildContext = $s.Context; dockerfile = $s.Dockerfile; sources = @($(if ($r.Producer) { $r.Producer.Sources } else { @() }))
        imageId = $(if ($r.Image) { $r.Image.Id } else { $null })
        imageCreated = (Format-Utc $r.Created)
        runningImageId = $r.RunId
        runningImageCreated = (Format-Utc $r.RunCreated)
        containers = @($r.Mine | ForEach-Object { [ordered]@{ name = $_.Name; state = $_.State } })
        newestSourceCommit = $(if ($r.Newest) { [ordered]@{ sha = $r.Newest.Sha; time = (Format-Utc $r.Newest.Time); subject = $r.Newest.Subject } } else { $null })
        flags = $flags
        ok = (@($r.Flags | Where-Object { $_.Problem }).Count -eq 0)
      })
  }
  $compared = @($services | Where-Object { $_.kind -ne 'pulled' })
  $flagged = @($compared | Where-Object { -not $_.ok })
  return [ordered]@{
    generatedAt = (Format-Utc $Now); repoRoot = $RepoRoot; rev = $Rev; thresholdHours = $ThresholdHours; engine = [bool]$DockerState.Engine
    summary = [ordered]@{ services = $services.Count; compared = $compared.Count; flagged = $flagged.Count; flaggedServices = @($flagged | ForEach-Object { $_.service }) }
    services = @($services)
  }
}

function Format-ImageAgeText {
  param($Report, [switch]$Brief)
  $out = New-Object System.Collections.ArrayList
  $compared = @($Report.services | Where-Object { $_.kind -ne 'pulled' })
  $flagged = @($compared | Where-Object { -not $_.ok })
  if (-not $Report.engine) { [void]$out.Add('docker engine not reachable: image times unavailable (sources only)') }
  if ($Brief) {
    if ($flagged.Count -eq 0) { [void]$out.Add(("{0} images compared, none stale (threshold {1} h)" -f $compared.Count, $Report.thresholdHours)); return , @($out) }
    [void]$out.Add(("{0} of {1} images flagged (threshold {2} h):" -f $flagged.Count, $compared.Count, $Report.thresholdHours))
    foreach ($s in $flagged) {
      [void]$out.Add(("  {0} [{1}] image {2}" -f $s.service, $s.project, $(if ($s.imageCreated) { $s.imageCreated } else { 'missing' })))
      foreach ($f in @($s.flags | Where-Object { $_.problem })) { [void]$out.Add(("    {0}: {1}" -f $f.code, $f.message)) }
    }
    return , @($out)
  }
  [void]$out.Add(("image-age  rev {0}  threshold {1} h  engine {2}  at {3}" -f $Report.rev, $Report.thresholdHours, $(if ($Report.engine) { 'up' } else { 'DOWN' }), $Report.generatedAt))
  $fmt = '{0,-26} {1,-16} {2,-9} {3,-16} {4,-24} {5}'
  [void]$out.Add(($fmt -f 'SERVICE (project)', 'IMAGE CREATED', 'AGE', 'RUNNING IMAGE', 'NEWEST SOURCE', 'FLAGS'))
  $now = [System.DateTimeOffset]::Parse($Report.generatedAt, [System.Globalization.CultureInfo]::InvariantCulture, [System.Globalization.DateTimeStyles]::AssumeUniversal)
  foreach ($s in $compared) {
    $created = if ($s.imageCreated) { ([System.DateTimeOffset]::Parse($s.imageCreated, [System.Globalization.CultureInfo]::InvariantCulture, [System.Globalization.DateTimeStyles]::AssumeUniversal)) } else { $null }
    $running = if (-not $s.runningImageCreated) { 'no container' } elseif ($s.runningImageId -eq $s.imageId) { 'same' } else { $s.runningImageCreated.Substring(0, 16).Replace('T', ' ') }
    $src = if ($s.newestSourceCommit) { $s.newestSourceCommit.time.Substring(0, 16).Replace('T', ' ') + ' ' + $s.newestSourceCommit.sha.Substring(0, 7) } else { '-' }
    $codes = (@($s.flags | ForEach-Object { $_.code }) -join ' ')
    $name = "$($s.service) ($($s.project))"
    [void]$out.Add(($fmt -f $name, $(if ($created) { $s.imageCreated.Substring(0, 16).Replace('T', ' ') } else { 'missing' }), $(if ($created) { Format-Span (($now - $created).TotalHours) } else { '-' }), $running, $src, $(if ($codes) { $codes } else { 'ok' })))
  }
  foreach ($s in $compared) { foreach ($f in $s.flags) { [void]$out.Add(("  {0}: {1} - {2}" -f $s.service, $f.code, $f.message)) } }
  $pulled = @($Report.services | Where-Object { $_.kind -eq 'pulled' } | ForEach-Object { $_.service })
  if ($pulled.Count -gt 0) { [void]$out.Add(('pulled images, not compared: ' + ($pulled -join ', '))) }
  [void]$out.Add(("summary: {0} compared, {1} flagged{2}" -f $compared.Count, $flagged.Count, $(if ($flagged.Count -gt 0) { ' (' + (($flagged | ForEach-Object { $_.service }) -join ', ') + ')' } else { '' })))
  return , @($out)
}

# Dot-sourcing (tests) loads the functions only.
if ($MyInvocation.InvocationName -eq '.') { return }

# ---------------------------------------------------------------- main
$ErrorActionPreference = 'Continue'
if (-not $RepoRoot) {
  $here = if ($PSScriptRoot) { $PSScriptRoot } else { Split-Path -Parent $MyInvocation.MyCommand.Path }
  $RepoRoot = (Resolve-Path (Join-Path $here '..\..')).Path
}
$RepoRoot = [System.IO.Path]::GetFullPath($RepoRoot).TrimEnd('\', '/')
if ($ComposeFile.Count -eq 0) {
  $ComposeFile = @()
  $main = Join-Path $RepoRoot 'docker-compose.yml'
  if (Test-Path -LiteralPath $main) { $ComposeFile += $main }
  $deploy = Join-Path $RepoRoot 'deploy'
  if (Test-Path -LiteralPath $deploy) { $ComposeFile += @(Get-ChildItem -LiteralPath $deploy -Filter 'docker-compose.*.yml' | Sort-Object Name | ForEach-Object { $_.FullName }) }
}
$services = @()
foreach ($f in $ComposeFile) {
  $p = if ([System.IO.Path]::IsPathRooted($f)) { $f } else { Join-Path $RepoRoot $f }
  if (-not (Test-Path -LiteralPath $p)) { [Console]::Error.WriteLine("image-age: compose file not found: $f"); continue }
  $services += @(Get-ComposeServices -Path $p -RepoRoot $RepoRoot -DefaultProject $DefaultProject)
}
$refs = @($services | ForEach-Object { $_.Image } | Select-Object -Unique)
$state = Get-DockerState -Docker (New-DockerRunner) -Refs $refs
$report = New-ImageAgeReport -Services $services -DockerState $state -CommitLookup (New-GitCommitLookup -RepoRoot $RepoRoot -Rev $Rev) -ThresholdHours $ThresholdHours -Rev $Rev -RepoRoot $RepoRoot
if ($Json) {
  $report | ConvertTo-Json -Depth 8
} else {
  Format-ImageAgeText -Report $report -Brief:$Brief | ForEach-Object { Write-Output $_ }
}
if ($Strict -and $report.summary.flagged -gt 0) { exit 1 }
exit 0
