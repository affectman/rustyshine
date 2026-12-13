#!/usr/bin/env pwsh
<#
.SYNOPSIS
The priority class the datagrams of a stream leave with, read on the lab guest's network card.

.DESCRIPTION
For a client that asks, the host marks the video and the audio of a stream
(experiments.traffic_priority). Whether Windows wrote the class into the IP header shows only
on the wire, so pktmon captures the stream's ports on the guest's network card and DscpProbe.ps1
counts the classes there.

Without a switch the host installed in the guest is checked, as its services run it. The network
service may not ask qWAVE for the mark, so the broker makes it. The experiment is turned on for
one stream of the Rustylight player (RUSTYSHINE_TRAFFIC_PRIORITY in the service's environment)
and off again. The qWAVE service is stopped first: the broker has to start it. Needs the
Rustylight player built, as Test-Lab.ps1 does.

-FromThisPc checks the other way a host marks: by itself, as a portable host that a person runs
does. qWAVE makes no flow on the loopback address, so this PC plays the host: the ignored test
priority::tests::marked_datagrams_leave_with_their_class sends marked datagrams from the stream's
ports to the guest. No stream may run from this PC meanwhile: the test binds ports 47998 and 48000.

Windows marks video CS5 (DSCP 40) and audio CS7 (DSCP 56). The first datagrams of a stream may
leave unmarked: the mark is made on a thread of its own while the sender already sends. The exit
code is 1 when a stream was not seen, left with another class, or left mostly unmarked.

  pwsh -File scripts/lab/Test-LabPriority.ps1
  pwsh -File scripts/lab/Test-LabPriority.ps1 -FromThisPc
#>
[CmdletBinding()]
param(
    [int]$Video = 40,
    [int]$Audio = 56,
    [switch]$FromThisPc
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
Install-LabTools
$log = @()

if ($FromThisPc) {
    . (Join-Path $repo 'scripts/env.ps1') *> $null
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
    if (-not $sent) { throw 'The test that sends the marked datagrams failed.' }
} else {
    Wait-LabGuest -Desktop -TimeoutSeconds 300
    if (-not (Test-LabViewerPaired)) { Register-LabViewer | Out-Null }
    $service = 'HKLM:\SYSTEM\CurrentControlSet\Services\RustyshineNetwork'
    # The experiment for the network service alone, next to whatever its environment already holds.
    Invoke-LabGuest @"
`$before = (Get-ItemProperty -Path '$service' -Name Environment -ErrorAction SilentlyContinue).Environment
Set-Content -LiteralPath 'C:\lab\priority-environment.txt' -Value @(`$before) -Encoding UTF8
`$with = @(`$before | Where-Object { `$_ -and `$_ -notmatch '^RUSTYSHINE_TRAFFIC_PRIORITY=' }) + 'RUSTYSHINE_TRAFFIC_PRIORITY=1'
New-ItemProperty -Path '$service' -Name Environment -PropertyType MultiString -Value `$with -Force | Out-Null
Stop-Service QWAVE -Force -ErrorAction SilentlyContinue
Restart-Service RustyshineNetwork -Force
"@ | Out-Null
    $out = Join-Path ([IO.Path]::GetTempPath()) "rustyshine-lab-priority-$PID"
    try {
        Invoke-LabGuest "& 'C:\lab\tools\DscpProbe.ps1' -Start" | Out-Null
        $run = Invoke-LabViewerFrameScenario -Output $out -Codec h264 -Presses 8
        $lines = @(Invoke-LabGuest "& 'C:\lab\tools\DscpProbe.ps1' -Stop")
        $log = @(Invoke-LabGuest @'
$newest = Get-ChildItem 'C:\ProgramData\Rustyshine\service-logs\network' -Filter 'network-*.log' | Sort-Object LastWriteTime | Select-Object -Last 1
Select-String -LiteralPath $newest.FullName -Pattern 'priority mark' | Select-Object -Last 2 | ForEach-Object { $_.Line }
'@)
    } finally {
        Invoke-LabGuest @"
`$before = @(Get-Content -LiteralPath 'C:\lab\priority-environment.txt' -ErrorAction SilentlyContinue | Where-Object { `$_ })
if (`$before) { New-ItemProperty -Path '$service' -Name Environment -PropertyType MultiString -Value `$before -Force | Out-Null }
else { Remove-ItemProperty -Path '$service' -Name Environment -ErrorAction SilentlyContinue }
Remove-Item -LiteralPath 'C:\lab\priority-environment.txt' -ErrorAction SilentlyContinue
Restart-Service RustyshineNetwork -Force
"@ | Out-Null
        Remove-Item -LiteralPath $out -Recurse -Force -ErrorAction SilentlyContinue
    }
    if (-not $run.Passed) { throw "The stream of the player failed:`n$($run.Check -join "`n")`n$($run.Client -join "`n")" }
}

$lines
$log
$failed = $false
foreach ($stream in @{ Name = 'video'; Class = $Video }, @{ Name = 'audio'; Class = $Audio }) {
    $seen = @{}
    foreach ($line in $lines) {
        if ($line -match "^$($stream.Name) DSCP (\d+): (\d+) datagrams") { $seen[[int]$Matches[1]] = [int]$Matches[2] }
    }
    $marked = [int]$seen[$stream.Class]
    $unmarked = [int]$seen[0]
    $other = @($seen.Keys | Where-Object { $_ -ne 0 -and $_ -ne $stream.Class })
    # A stream from this PC is marked before its first datagram; the installed host marks while it sends.
    $late = if ($FromThisPc) { 0 } else { $marked }
    if ($other -or $marked -eq 0 -or $unmarked -gt $late) {
        $classes = if ($seen.Count) { ($seen.Keys | Sort-Object | ForEach-Object { "DSCP ${_}: $($seen[$_])" }) -join ', ' } else { 'nothing' }
        Write-Host "The $($stream.Name) datagrams left as $classes; expected DSCP $($stream.Class)." -ForegroundColor Red
        $failed = $true
    }
}
if ($failed) { exit 1 }
Write-Host "The stream's datagrams carry their classes: video DSCP $Video, audio DSCP $Audio."
