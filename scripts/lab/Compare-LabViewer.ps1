<#
.SYNOPSIS
Compare two builds of the Rustylight player in the lab: the picture scenario through each, in
ABBA order, and a table of what changed.

.DESCRIPTION
Each round streams the guest's Desktop through one player build while FrameProbe.ps1 flips its
centre square on Space (see Invoke-LabViewerFrameScenario). The order A, B, B, A repeats -Rounds
times, so a drift of the guest or the network over the run falls on both builds alike.

Per round: press to frame (p50, p95: key sent until the access unit that shows it arrived, on
the player's clock), the player's CPU time per second of stream (all its threads), received and
presented frames per second, decode and submit time, and the host's latency probe.

Both builds must be paired already (Test-Lab.ps1 does it, or Register-LabViewer): they share the
lab's player profile. The press-to-frame spread in this VM is about 10 ms, so differences under
2-3 ms need many rounds to show.

  pwsh -File scripts/lab/Compare-LabViewer.ps1 -A ../rustylight/target/ab/baseline/rustylight.exe `
       -B ../rustylight/target/release/rustylight.exe -Rounds 2

The report goes to target/lab/ab-<time>/: one folder per round and compare.json.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$A,
    [Parameter(Mandatory)][string]$B,
    [int]$Rounds = 1,
    [ValidateSet('h264', 'hevc')][string]$Codec = 'h264',
    [int]$Presses = 40,
    [string]$Output = (Join-Path $PSScriptRoot "../../target/lab/ab-$(Get-Date -Format 'yyyyMMdd-HHmmss')")
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
$builds = @{ A = (Resolve-Path -LiteralPath $A).Path; B = (Resolve-Path -LiteralPath $B).Path }
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
Wait-LabGuest -Desktop -TimeoutSeconds 300
Install-LabTools

$previous = $env:RUSTYLIGHT_VIEWER
$runs = [Collections.Generic.List[object]]::new()
try {
    $index = 0
    foreach ($round in 1..$Rounds) {
        foreach ($label in 'A', 'B', 'B', 'A') {
            $index++
            $env:RUSTYLIGHT_VIEWER = $builds[$label]
            $dir = Join-Path $out "$index-$label"
            Write-Host "==> round $round, $label ($index)"
            $run = Invoke-LabViewerFrameScenario -Output $dir -Codec $Codec -Presses $Presses
            Remove-Item -LiteralPath "$($run.Report).video" -ErrorAction SilentlyContinue
            $check = Get-Content -Raw -LiteralPath (Join-Path $dir "viewer-frame-$Codec/frame-check.json") -ErrorAction SilentlyContinue |
                ConvertFrom-Json
            $s = $run.Session
            $runs.Add([pscustomobject]@{
                Build = $label
                Passed = $run.Passed
                P50 = $check.p50_ms
                P95 = $check.p95_ms
                Cpu = if ($s) { [math]::Round($s.client_cpu_percent, 2) }
                Received = if ($s) { [math]::Round($s.video_received_fps, 1) }
                Presented = if ($s) { [math]::Round($s.video_present_submissions_fps, 1) }
                DecodeMs = if ($s) { [math]::Round($s.decode_and_submit_avg_ms, 3) }
                ProbeMs = if ($s -and $null -ne $s.interval_input_to_frame_avg_ms) { [math]::Round($s.interval_input_to_frame_avg_ms, 1) }
            })
        }
    }
} finally {
    $env:RUSTYLIGHT_VIEWER = $previous
}

$median = {
    param($values)
    $sorted = @($values | Where-Object { $null -ne $_ } | Sort-Object)
    if (-not $sorted) { return $null }
    $sorted[[int][math]::Floor(($sorted.Count - 1) / 2)]
}
$summary = foreach ($label in 'A', 'B') {
    $mine = $runs | Where-Object Build -eq $label
    [pscustomobject]@{
        Build = $label
        Path = $builds[$label]
        Runs = @($mine).Count
        Passed = @($mine | Where-Object Passed).Count
        P50 = & $median ($mine.P50)
        P95 = & $median ($mine.P95)
        CpuPercent = & $median ($mine.Cpu)
        DecodeMs = & $median ($mine.DecodeMs)
        PresentedFps = & $median ($mine.Presented)
    }
}
[pscustomobject]@{ codec = $Codec; presses = $Presses; runs = $runs; summary = $summary } |
    ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $out 'compare.json') -Encoding utf8
$runs | Format-Table -AutoSize | Out-Host
$summary | Format-Table Build, Runs, Passed, P50, P95, CpuPercent, DecodeMs, PresentedFps -AutoSize | Out-Host
Write-Host "Report: $out"
