# Pester tests for scripts/ops/image-age.ps1 (fake compose text, Dockerfile, docker and git: nothing real is touched).
# Run: Invoke-Pester scripts\tests\image-age.Tests.ps1   (written for Pester 3.4 to 5; assertions use throw, not Should)
function Assert-Eq($Actual, $Expected, $What = '') { if ("$Actual" -ne "$Expected") { throw "$What expected '$Expected' got '$Actual'" } }
function Assert-True($Cond, $What = '') { if (-not $Cond) { throw "not true: $What" } }

Describe 'image-age' {
  BeforeAll {
    . (Join-Path (Split-Path -Parent $PSScriptRoot) 'ops\image-age.ps1')
    function T($s) { [System.DateTimeOffset]::Parse($s, [System.Globalization.CultureInfo]::InvariantCulture, [System.Globalization.DateTimeStyles]::AssumeUniversal) }
    function Svc($name, $image, $build = $true, $project = 'p', $sources = @('crates', 'Dockerfile.bot')) {
      [pscustomobject]@{ Service = $name; Project = $project; File = 'docker-compose.yml'; Image = $image; HasBuild = $build; Context = '.'; Dockerfile = 'Dockerfile.bot'; Sources = $sources; Mounts = @(); DockerfileFound = $true }
    }
    function State($images, $containers = @()) { @{ Engine = $true; Images = $images; Containers = $containers } }
    $commit = { param($paths) [pscustomobject]@{ Sha = 'abcdef1234567'; Time = (T '2026-12-20T00:00:00Z'); Subject = 'x' } }
  }

  It 'parses services, anchors, merge keys, lists and block scalars' {
    $y = @('name: Mm-AB', 'x-v: &v', '  image: img:1', '  volumes:', '    - ./config:/app/config:ro', 'services:', '  a:', '    <<: *v', '    command: |', '      echo # not a comment', '    ports: ["1:2"]  # c', '  b:', '    build: .')
    $d = ConvertFrom-ComposeText $y
    Assert-Eq $d['name'] 'Mm-AB'
    Assert-Eq $d['services']['a']['image'] 'img:1'
    Assert-Eq $d['services']['a']['volumes'][0] './config:/app/config:ro'
    Assert-Eq $d['services']['a']['ports'] '["1:2"]'
    Assert-Eq $d['services']['b']['build'] '.'
  }

  It 'takes COPY sources from the build context, skips stage copies, URLs and continuation lines' {
    $df = @('FROM a AS b', 'COPY Cargo.toml Cargo.lock ./', 'COPY --chown=1:1 crates ./crates', 'COPY --from=b /x /y', 'ADD https://h/f /f', 'COPY ["a b", "c"]', '# COPY nope /n', 'COPY config \', '  ./config')
    $s = Get-DockerfileSources $df
    Assert-Eq ($s -join ',') 'Cargo.toml,Cargo.lock,crates,a b,config'
  }

  It 'reads the real compose files: names images, projects, shares ab variants and drops mounted COPY sources' {
    $root = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
    $main = @(Get-ComposeServices -Path (Join-Path $root 'docker-compose.yml') -RepoRoot $root)
    $btc = $main | Where-Object { $_.Service -eq 'bot-btc' }
    Assert-Eq $btc.Image 'marketmaking-bot-btc:latest'
    Assert-True ($btc.Sources -contains 'crates') 'crates is a source'
    Assert-True (-not ($btc.Sources -contains 'config')) 'config is bind-mounted, not a source'
    Assert-True ($btc.Sources -contains 'Dockerfile.bot') 'dockerfile is a source'
    $ab = @(Get-ComposeServices -Path (Join-Path $root 'deploy\docker-compose.ab.yml') -RepoRoot $root)
    Assert-Eq $ab[0].Project 'mm-ab'
    Assert-Eq $ab[0].Image 'marketmaking-bot:latest'
    Assert-True (-not $ab[0].HasBuild) 'ab variant has no build'
  }

  It 'flags the OPS-08 case: old image, newer siblings, newer sources' {
    $svcs = @((Svc 'bot' 'p-bot:latest'), (Svc 'bot-btc' 'p-bot-btc:latest'))
    $imgs = @{ 'p-bot:latest' = @{ Id = 'i1'; Created = (T '2026-12-16T02:00:00Z') }; 'p-bot-btc:latest' = @{ Id = 'i2'; Created = (T '2026-12-07T03:00:00Z') } }
    $r = New-ImageAgeReport -Services $svcs -DockerState (State $imgs) -CommitLookup $commit -ThresholdHours 24 -Now (T '2026-12-22T00:00:00Z')
    $btc = $r.services | Where-Object { $_.service -eq 'bot-btc' }
    Assert-Eq (($btc.flags | ForEach-Object { $_.code }) -join ',') 'STALE_SOURCE,OLDER_THAN_SIBLING'
    Assert-Eq $r.summary.flagged 2
    Assert-Eq $btc.ok $false
  }

  It 'is clean when images are newer than sources and within the threshold of each other' {
    $svcs = @((Svc 'bot' 'p-bot:latest'), (Svc 'bot-btc' 'p-bot-btc:latest'))
    $imgs = @{ 'p-bot:latest' = @{ Id = 'i1'; Created = (T '2026-12-21T10:00:00Z') }; 'p-bot-btc:latest' = @{ Id = 'i2'; Created = (T '2026-12-21T01:00:00Z') } }
    $r = New-ImageAgeReport -Services $svcs -DockerState (State $imgs) -CommitLookup $commit -ThresholdHours 24
    Assert-Eq $r.summary.flagged 0
  }

  It 'flags a container left on an older image than the tag, and compares shared images to their builder' {
    $svcs = @((Svc 'bot' 'p-bot:latest'), (Svc 'eth-b' 'p-bot:latest' $false 'ab'))
    $imgs = @{ 'p-bot:latest' = @{ Id = 'new'; Created = (T '2026-12-21T10:00:00Z') }; 'old' = @{ Id = 'old'; Created = (T '2026-12-21T09:00:00Z') } }
    $cont = @([pscustomobject]@{ Project = 'ab'; Service = 'eth-b'; Name = 'ab-eth-b-1'; State = 'exited'; ImageId = 'old' })
    $r = New-ImageAgeReport -Services $svcs -DockerState (State $imgs $cont) -CommitLookup $commit
    $eb = $r.services | Where-Object { $_.service -eq 'eth-b' }
    Assert-Eq $eb.kind 'shared'
    Assert-True ((@($eb.flags | ForEach-Object { $_.code })) -contains 'RUNNING_BEHIND_IMAGE') 'running behind'
  }

  It 'leaves pulled images alone and treats a missing tag as a note, not a problem' {
    $svcs = @((Svc 'db' 'timescale/x:1' $false), (Svc 'new' 'p-new:latest'))
    $r = New-ImageAgeReport -Services $svcs -DockerState (State @{ 'timescale/x:1' = @{ Id = 'd'; Created = (T '2020-01-01T00:00:00Z') } }) -CommitLookup $commit
    Assert-Eq $r.summary.flagged 0
    Assert-Eq (($r.services | Where-Object { $_.service -eq 'new' }).flags[0].code) 'NO_IMAGE'
  }

  It 'parses docker output through a fake runner and emits valid JSON and text' {
    $fake = {
      param([string[]]$DockerArgs)
      $a = $DockerArgs -join ' '
      $o = switch -Regex ($a) {
        '^info' { @('27.0') }
        '^ps' { @('abc123|p-bot-1|running|com.docker.compose.project=p,com.docker.compose.service=bot,x=y') }
        '^container inspect' { @('abc123ffff|sha256:aaa') }
        '^image inspect' { @('sha256:aaa|2026-12-21T10:00:00.123456789Z|p-bot:latest;') }
        default { @() }
      }
      [pscustomobject]@{ Code = 0; Out = $o }
    }
    $st = Get-DockerState -Docker $fake -Refs @('p-bot:latest')
    Assert-True $st.Engine 'engine'
    Assert-Eq $st.Containers[0].ImageId 'sha256:aaa'
    Assert-Eq $st.Images['p-bot:latest'].Created.UtcDateTime.Hour 10
    $r = New-ImageAgeReport -Services @((Svc 'bot' 'p-bot:latest')) -DockerState $st -CommitLookup $commit
    $j = $r | ConvertTo-Json -Depth 8 | ConvertFrom-Json
    Assert-Eq $j.services[0].runningImageId 'sha256:aaa'
    Assert-True ((Format-ImageAgeText -Report $r -Brief).Count -ge 1) 'brief text'
    Assert-True ((Format-ImageAgeText -Report $r).Count -ge 3) 'table text'
  }

  It 'reports an unreachable engine without failing' {
    $down = { param([string[]]$DockerArgs) [pscustomobject]@{ Code = 1; Out = @() } }
    $st = Get-DockerState -Docker $down -Refs @('x:latest')
    Assert-True (-not $st.Engine) 'engine down'
    $r = New-ImageAgeReport -Services @((Svc 'bot' 'x:latest')) -DockerState $st -CommitLookup $commit
    Assert-Eq $r.summary.flagged 0
    Assert-Eq $r.engine $false
  }
}
