<#
.SYNOPSIS
A long run against the host installed in the lab guest: stream after stream, for a number of
rounds or for hours, and what every process of the host holds after each of them. A host that
leaks handles, threads or memory with each stream fails here, where a short run never shows it.

.DESCRIPTION
Each round plays the controller scenario over a real stream (connect, stream, input, leave) and
then reads, for every rustyshine.exe in the guest, its handles, threads and private memory. The
first rounds warm the host up (caches, the encoder, the first worker); the growth is measured
from the end of the warm-up to the end of the run. The run fails when a process grows by more
than the limits below, or when a round fails.

  pwsh -File scripts/lab/Test-LabSoak.ps1 -Rounds 100
  pwsh -File scripts/lab/Test-LabSoak.ps1 -Hours 2

Needs the lab prepared as for Test-Lab.ps1 and a paired labclient (Test-Lab.ps1 pairs it).
#>
[CmdletBinding()]
param(
    [int]$Rounds = 50,
    # Run for this long instead of a number of rounds.
    [double]$Hours = 0,
    [int]$WarmUp = 5,
    [int]$MaxHandleGrowth = 300,
    [int]$MaxThreadGrowth = 20,
    [int]$MaxMemoryGrowthMB = 64,
    # A run right after Test-Lab.ps1 finds the session of its last stream held for a minute,
    # in case that client comes back. The first round waits it out.
    [int]$SettleSeconds = 70,
    [string]$Output = (Join-Path $PSScriptRoot "../../target/lab/soak-$(Get-Date -Format 'yyyyMMdd-HHmmss')")
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
Wait-LabGuest -Desktop -TimeoutSeconds 300

function Read-HostProcesses {
    $lines = Invoke-LabGuest @'
Get-CimInstance Win32_Process -Filter "Name = 'rustyshine.exe'" | ForEach-Object {
    $role = if ($_.CommandLine -match '--(network-service|console-service|console-worker|owner-panel|session-input)') { $Matches[1] } else { 'host' }
    "{0}|{1}|{2}|{3}|{4}" -f $role, $_.ProcessId, $_.HandleCount, $_.ThreadCount, $_.PrivatePageCount
}
'@
    foreach ($line in $lines) {
        $role, $id, $handles, $threads, $private = "$line".Split('|')
        if (-not $private) { continue }
        [pscustomobject]@{ Role = $role; Id = [int]$id; Handles = [int]$handles; Threads = [int]$threads; PrivateMB = [math]::Round([double]$private / 1MB, 1) }
    }
}

if ($SettleSeconds -gt 0) { Start-Sleep -Seconds $SettleSeconds }
$samples = [Collections.Generic.List[object]]::new()
$failures = 0
$started = Get-Date
$round = 0
while ($true) {
    $round++
    if ($Hours -gt 0) {
        if (((Get-Date) - $started).TotalHours -ge $Hours) { break }
    } elseif ($round -gt $Rounds) { break }
    $run = Invoke-LabScenario -Kind xbox -Report (Join-Path $out "round-$round.json")
    if (-not $run.Passed) {
        $failures++
        $run.Client | Set-Content -LiteralPath (Join-Path $out "round-$round-failed.txt") -Encoding utf8
        Write-Host "round $round failed:`n$($run.Client -join "`n")" -ForegroundColor Red
    }
    foreach ($process in Read-HostProcesses) {
        $samples.Add([pscustomobject]@{ Round = $round; Role = $process.Role; Id = $process.Id; Handles = $process.Handles; Threads = $process.Threads; PrivateMB = $process.PrivateMB })
    }
    Write-Host ("round {0}: {1}" -f $round, (($samples | Where-Object Round -eq $round | ForEach-Object { "$($_.Role) h$($_.Handles) t$($_.Threads) $($_.PrivateMB)MB" }) -join ', '))
}
$samples | Export-Csv -LiteralPath (Join-Path $out 'processes.csv') -NoTypeInformation

# Growth of each process that lived from the end of the warm-up to the end: a worker started
# anew by a transition is a new process and starts its own count.
$last = ($samples | Measure-Object Round -Maximum).Maximum
$verdicts = foreach ($group in ($samples | Group-Object Id)) {
    $from = $group.Group | Where-Object { $_.Round -ge [math]::Min($WarmUp, $last) } | Select-Object -First 1
    $to = $group.Group | Select-Object -Last 1
    if (-not $from -or $from.Round -eq $to.Round) { continue }
    [pscustomobject]@{
        Role = $to.Role; Id = $to.Id; From = $from.Round; To = $to.Round
        Handles = $to.Handles - $from.Handles; Threads = $to.Threads - $from.Threads
        MemoryMB = [math]::Round($to.PrivateMB - $from.PrivateMB, 1)
        Leaks = ($to.Handles - $from.Handles -gt $MaxHandleGrowth) -or ($to.Threads - $from.Threads -gt $MaxThreadGrowth) -or
            ($to.PrivateMB - $from.PrivateMB -gt $MaxMemoryGrowthMB)
    }
}
$verdicts | Format-Table -AutoSize | Out-String | Write-Host
$summary = [pscustomobject]@{ rounds = $round - 1; failures = $failures; growth = $verdicts; started = $started; ended = Get-Date }
$summary | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $out 'summary.json') -Encoding utf8
$leaking = @($verdicts | Where-Object Leaks)
"Report: $out"
if ($failures -or $leaking) {
    Write-Host "FAIL: $failures failed rounds, $($leaking.Count) processes grew beyond the limits" -ForegroundColor Red
    exit 1
}
"$($round - 1) rounds, no failures, no process grew beyond the limits"
