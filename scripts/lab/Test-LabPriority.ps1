#!/usr/bin/env pwsh
<#
.SYNOPSIS
The priority class a stream's datagrams leave this PC with, read on the lab guest's network card.

.DESCRIPTION
For a client that asks, the host marks the video and the audio of a stream
(experiments.traffic_priority). Whether Windows wrote the class into the IP header shows only
on the wire: qWAVE makes no flow on the loopback address, and the host in the guest cannot
mark at all, because the qWAVE service does not start there. So this PC plays the host. The
ignored test priority::tests::marked_datagrams_leave_with_their_class sends marked datagrams
from the stream's ports to the guest, pktmon captures them on the guest's network card, and
DscpProbe.ps1 counts their classes there.

Windows marks video CS5 (DSCP 40) and audio CS7 (DSCP 56). The exit code is 1 when a stream
arrived with another class or did not arrive.

No stream may run from this PC meanwhile: the test binds the stream's ports, 47998 and 48000.

  pwsh -File scripts/lab/Test-LabPriority.ps1
#>
[CmdletBinding()]
param(
    [int]$Video = 40,
    [int]$Audio = 56
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
. (Join-Path $repo 'scripts/env.ps1') *> $null
Install-LabTools
$address = (Get-LabAddress) -replace ':\d+$', ''
Invoke-LabGuest "& 'C:\lab\tools\DscpProbe.ps1' -Start" | Out-Null
$sent = $false
try {
    $env:RUSTYSHINE_TEST_PRIORITY_PROBE = "${address}:47998"
    $output = & cargo test --manifest-path (Join-Path $repo 'Cargo.toml') -p rustyshine-protocol --locked `
        marked_datagrams_leave_with_their_class -- --ignored 2>&1
    $sent = $LASTEXITCODE -eq 0
    if (-not $sent) { $output | Select-Object -Last 30 | ForEach-Object { Write-Host $_ } }
} finally {
    Remove-Item Env:RUSTYSHINE_TEST_PRIORITY_PROBE -ErrorAction SilentlyContinue
    $lines = @(Invoke-LabGuest "& 'C:\lab\tools\DscpProbe.ps1' -Stop")
}
$lines
if (-not $sent) { throw 'The test that sends the marked datagrams failed.' }
$failed = $false
foreach ($stream in @{ Name = 'video'; Class = $Video }, @{ Name = 'audio'; Class = $Audio }) {
    $seen = @($lines | Where-Object { $_ -match "^$($stream.Name) DSCP (\d+): \d+ datagrams" } | ForEach-Object { [int]$Matches[1] })
    if ($seen.Count -ne 1 -or $seen[0] -ne $stream.Class) {
        $classes = if ($seen) { $seen -join ', ' } else { 'nothing' }
        Write-Host "The $($stream.Name) datagrams came with DSCP $classes; expected $($stream.Class)." -ForegroundColor Red
        $failed = $true
    }
}
if ($failed) { exit 1 }
Write-Host "The stream's datagrams carry their classes: video DSCP $Video, audio DSCP $Audio."
