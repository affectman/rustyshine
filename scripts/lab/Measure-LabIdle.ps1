#!/usr/bin/env pwsh
<#
.SYNOPSIS
Measure how often the Rustyshine installed in the lab guest wakes up while nothing streams.

.DESCRIPTION
Runs IdleProbe.ps1 in the guest and prints its lines: one per process with its busiest
threads, and the total. With -MaxWakeups the exit code is 1 when the total is above it, so
a run after Test-Lab.ps1 catches a wait that became a poll again.

Measure a host that has been idle for a minute: the broker looks at the sessions every
150 ms for ten seconds after a stream ends or a session changes.

  pwsh -File scripts/lab/Measure-LabIdle.ps1                     # 40 s
  pwsh -File scripts/lab/Measure-LabIdle.ps1 -Seconds 60 -MaxWakeups 120

Rustyshine 1.7.0: 380 wakeups/s and 0.68 % of a core. With the waits of 2026-12-11: 60 and 0.05 %.
#>
[CmdletBinding()]
param(
    [int]$Seconds = 40,
    # Fail above this many wakeups a second in total.
    [double]$MaxWakeups
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
Install-LabTools
$lines = Invoke-LabGuest "& 'C:\lab\tools\IdleProbe.ps1' -Seconds $Seconds"
$lines
$total = $lines | Where-Object { $_ -like 'TOTAL: *' } | Select-Object -Last 1
if ("$total" -notmatch '^TOTAL: ([\d.]+) wakeups/s') { throw 'The guest reported no total.' }
if ($PSBoundParameters.ContainsKey('MaxWakeups')) {
    $wakeups = [double]::Parse($Matches[1], [Globalization.CultureInfo]::InvariantCulture)
    if ($wakeups -gt $MaxWakeups) {
        Write-Host "The idle host wakes $wakeups times a second; the limit is $MaxWakeups." -ForegroundColor Red
        exit 1
    }
}
