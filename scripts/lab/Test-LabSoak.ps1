<#
.SYNOPSIS
A long run against the host installed in the lab guest: stream after stream, for a number of
rounds or for hours, and what every process of the host holds after each of them. A host that
leaks handles, threads or memory with each stream fails here, where a short run never shows it.

.DESCRIPTION
Each round opens a real stream (the controller scenario, or with -Kind desktop a stream with no
input at all) and then reads, for every rustyshine.exe in the guest, its handles by object type,
threads and private memory (HandleProbe.ps1). After the last round the host idles for
-IdleSeconds and is read once more, so a handle that is only released late tells itself apart
from one that is never released.

The first -WarmUp rounds warm the host up (caches, the encoder, the first worker). From then on
every process is judged on its trend: the median of the slopes between every two rounds
(Theil-Sen), in handles, threads and megabytes per round. One stream that leaves one handle
behind is a slope of 1 however noisy the readings are, and a spike in one round moves the median
not at all. The growth from the end of the warm-up to the end is checked as well.

A run proves nothing when the process it should judge was not there to judge, so each of these
fails it too:
  - a process that ran in every round under more than one id (it was restarted, and the count
    started again);
  - a process that ran after the warm-up and was gone at the end;
  - fewer than -MinRounds rounds after the warm-up;
  - no process to judge at all.
A process that came and went between rounds is reported and not judged.

  pwsh -File scripts/lab/Test-LabSoak.ps1 -Rounds 100
  pwsh -File scripts/lab/Test-LabSoak.ps1 -Rounds 100 -Kind desktop
  pwsh -File scripts/lab/Test-LabSoak.ps1 -Hours 2
  pwsh -File scripts/lab/Test-LabSoak.ps1 -Samples target/lab/soak-<time>/processes.csv

Needs the lab prepared as for Test-Lab.ps1 and a paired labclient (Test-Lab.ps1 pairs it).
-Samples judges the readings a run saved instead of running one.
#>
[CmdletBinding()]
param(
    [int]$Rounds = 50,
    # Run for this long instead of a number of rounds.
    [double]$Hours = 0,
    # xbox, ds4 and dualsense: the controller scenario over a stream. desktop: a stream with no input.
    [ValidateSet('xbox', 'ds4', 'dualsense', 'desktop')][string]$Kind = 'xbox',
    [int]$WarmUp = 5,
    [int]$MinRounds = 10,
    [int]$MaxHandleGrowth = 300,
    [int]$MaxThreadGrowth = 20,
    [int]$MaxMemoryGrowthMB = 64,
    [double]$MaxHandleSlope = 0.2,
    [double]$MaxThreadSlope = 0.05,
    [double]$MaxMemorySlopeMB = 0.25,
    # A run right after Test-Lab.ps1 finds the session of its last stream held for a minute,
    # in case that client comes back. The first round waits it out.
    [int]$SettleSeconds = 70,
    [int]$IdleSeconds = 120,
    [string]$Output = (Join-Path $PSScriptRoot "../../target/lab/soak-$(Get-Date -Format 'yyyyMMdd-HHmmss')"),
    [string]$Samples
)
$ErrorActionPreference = 'Stop'
$invariant = [Globalization.CultureInfo]::InvariantCulture

function ConvertFrom-TypeCounts([string]$Text) {
    $counts = [ordered]@{}
    foreach ($pair in "$Text".Split(';', [StringSplitOptions]::RemoveEmptyEntries)) {
        $name, $count = $pair.Split('=')
        $counts[$name] = [int]$count
    }
    $counts
}

# The median of the slopes between every two points: one outlier moves it not at all.
function Get-Slope([double[]]$X, [double[]]$Y) {
    $slopes = [Collections.Generic.List[double]]::new()
    for ($i = 0; $i -lt $X.Count; $i++) {
        for ($j = $i + 1; $j -lt $X.Count; $j++) {
            if ($X[$j] -ne $X[$i]) { $slopes.Add(($Y[$j] - $Y[$i]) / ($X[$j] - $X[$i])) }
        }
    }
    if ($slopes.Count -eq 0) { return 0.0 }
    $slopes.Sort()
    $middle = [int][math]::Floor($slopes.Count / 2)
    if ($slopes.Count % 2) { $slopes[$middle] } else { ($slopes[$middle - 1] + $slopes[$middle]) / 2 }
}

function Get-Verdicts($All) {
    $rounds = @($All | Where-Object Phase -eq 'round')
    $last = ($rounds | Measure-Object Round -Maximum).Maximum
    $after = @($rounds | Where-Object { $_.Round -ge [math]::Min($WarmUp, $last) })
    $roundsAfter = @($after | Select-Object -ExpandProperty Round -Unique | Sort-Object)
    $first, $end = $roundsAfter[0], $roundsAfter[-1]
    $problems = [Collections.Generic.List[string]]::new()
    if ($roundsAfter.Count -lt $MinRounds) {
        $problems.Add("only $($roundsAfter.Count) rounds after the warm-up of $WarmUp, $MinRounds needed")
    }
    $verdicts = foreach ($group in ($after | Group-Object Role)) {
        $role = $group.Name
        $present = @($group.Group | Select-Object -ExpandProperty Round -Unique)
        $ids = @($group.Group | Select-Object -ExpandProperty Id -Unique)
        $verdict = [ordered]@{ Role = $role; Id = ($ids -join ','); From = $null; To = $null; Status = 'judged'; Handles = $null; Threads = $null; MemoryMB = $null
            HandleSlope = $null; ThreadSlope = $null; MemorySlopeMB = $null; IdleHandles = $null; GrowingTypes = ''; Leaks = $false; Reason = '' }
        if ($present.Count -eq $roundsAfter.Count -and $ids.Count -gt 1) {
            $verdict.Status = 'restarted'; $verdict.Leaks = $true
            $verdict.Reason = "ran under $($ids.Count) ids, so its count started again"
        } elseif ($present.Count -lt $roundsAfter.Count) {
            if ($present -contains $first -and $present -notcontains $end) {
                $verdict.Status = 'gone'; $verdict.Leaks = $true
                $verdict.Reason = "ran after the warm-up and was gone by round $end"
            } else {
                $verdict.Status = 'transient'
                $verdict.Reason = "in $($present.Count) of $($roundsAfter.Count) rounds"
            }
        } else {
            $points = @($group.Group | Sort-Object Round)
            $x = [double[]]@($points.Round)
            $from, $to = $points[0], $points[-1]
            $verdict.From = $from.Round; $verdict.To = $to.Round
            $verdict.Handles = $to.Handles - $from.Handles
            $verdict.Threads = $to.Threads - $from.Threads
            $verdict.MemoryMB = [math]::Round($to.PrivateMB - $from.PrivateMB, 1)
            $verdict.HandleSlope = [math]::Round((Get-Slope $x ([double[]]@($points.Handles))), 3)
            $verdict.ThreadSlope = [math]::Round((Get-Slope $x ([double[]]@($points.Threads))), 3)
            $verdict.MemorySlopeMB = [math]::Round((Get-Slope $x ([double[]]@($points.PrivateMB))), 3)
            $idle = $All | Where-Object { $_.Phase -eq 'idle' -and $_.Id -eq $to.Id } | Select-Object -First 1
            if ($idle) { $verdict.IdleHandles = $idle.Handles - $from.Handles }
            # The object types behind a trend, for the one who looks for the leak.
            $names = @($points | ForEach-Object { (ConvertFrom-TypeCounts $_.Types).Keys } | Select-Object -Unique)
            $verdict.GrowingTypes = (@(foreach ($name in $names) {
                $y = [double[]]@($points | ForEach-Object { $c = ConvertFrom-TypeCounts $_.Types; if ($c.Contains($name)) { $c[$name] } else { 0 } })
                $slope = Get-Slope $x $y
                $net = $y[-1] - $y[0]
                if ($slope -ge 0.1 -or $net -ge 5) { '{0} {1:+0;-0} ({2}/round)' -f $name, $net, ([math]::Round($slope, 2)).ToString($invariant) }
            }) -join ', ')
            $reasons = @(
                if ($verdict.Handles -gt $MaxHandleGrowth) { "handles +$($verdict.Handles) > $MaxHandleGrowth" }
                if ($verdict.Threads -gt $MaxThreadGrowth) { "threads +$($verdict.Threads) > $MaxThreadGrowth" }
                if ($verdict.MemoryMB -gt $MaxMemoryGrowthMB) { "memory +$($verdict.MemoryMB) MB > $MaxMemoryGrowthMB" }
                if ($verdict.HandleSlope -gt $MaxHandleSlope) { "handles grow $($verdict.HandleSlope.ToString($invariant))/round > $($MaxHandleSlope.ToString($invariant))" }
                if ($verdict.ThreadSlope -gt $MaxThreadSlope) { "threads grow $($verdict.ThreadSlope.ToString($invariant))/round > $($MaxThreadSlope.ToString($invariant))" }
                if ($verdict.MemorySlopeMB -gt $MaxMemorySlopeMB) { "memory grows $($verdict.MemorySlopeMB.ToString($invariant)) MB/round > $($MaxMemorySlopeMB.ToString($invariant))" }
            )
            $verdict.Leaks = $reasons.Count -gt 0
            $verdict.Reason = $reasons -join '; '
        }
        [pscustomobject]$verdict
    }
    if (-not @($verdicts | Where-Object Status -eq 'judged')) { $problems.Add('no process of the host ran through the whole run') }
    [pscustomobject]@{ Verdicts = @($verdicts); Problems = @($problems) }
}

function Write-Verdicts($Result) {
    $Result.Verdicts | Format-Table Role, Id, Status, From, To, Handles, HandleSlope, IdleHandles, Threads, ThreadSlope, MemoryMB, MemorySlopeMB -AutoSize |
        Out-String -Width 200 | Write-Host
    foreach ($verdict in $Result.Verdicts | Where-Object { $_.GrowingTypes -or $_.Reason }) {
        $parts = @($verdict.Reason) + @(if ($verdict.GrowingTypes) { "growing: $($verdict.GrowingTypes)" }) | Where-Object { $_ }
        Write-Host "$($verdict.Role) $($verdict.Status): $($parts -join '; ')"
    }
    foreach ($problem in $Result.Problems) { Write-Host $problem -ForegroundColor Red }
}

if ($Samples) {
    $all = @(Import-Csv -LiteralPath $Samples | ForEach-Object {
        [pscustomobject]@{ Phase = $_.Phase; Round = [int]$_.Round; Role = $_.Role; Id = [int]$_.Id; Handles = [int]$_.Handles
            Threads = [int]$_.Threads; PrivateMB = [double]::Parse($_.PrivateMB, $invariant); Types = $_.Types }
    })
    $result = Get-Verdicts $all
    Write-Verdicts $result
    $leaking = @($result.Verdicts | Where-Object Leaks)
    if ($leaking -or $result.Problems) {
        Write-Host "FAIL: $($leaking.Count) processes grew or were not there to judge, $($result.Problems.Count) problems with the run" -ForegroundColor Red
        exit 1
    }
    'no process grew'
    exit 0
}

Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
Update-LabClient
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
Wait-LabGuest -Desktop -TimeoutSeconds 300
Copy-ToLabGuest -Path (Join-Path $PSScriptRoot 'HandleProbe.ps1') -Destination 'C:\lab\tools'

function Read-HostProcesses([string]$Phase, [int]$Round) {
    foreach ($line in Invoke-LabGuest "& 'C:\lab\tools\HandleProbe.ps1'") {
        $role, $id, $handles, $threads, $private, $types = "$line".Split('|')
        if (-not $private) { continue }
        [pscustomobject]@{ Phase = $Phase; Round = $Round; Role = $role; Id = [int]$id; Handles = [int]$handles; Threads = [int]$threads
            PrivateMB = [math]::Round([double]$private / 1MB, 1); Types = $types }
    }
}

if ($SettleSeconds -gt 0) { Start-Sleep -Seconds $SettleSeconds }
$readings = [Collections.Generic.List[object]]::new()
$failures = 0
$started = Get-Date
$round = 0
while ($true) {
    $round++
    if ($Hours -gt 0) {
        if (((Get-Date) - $started).TotalHours -ge $Hours) { break }
    } elseif ($round -gt $Rounds) { break }
    $run = if ($Kind -eq 'desktop') { Invoke-LabLaunch -Title Desktop } else {
        Invoke-LabScenario -Kind $Kind -Report (Join-Path $out "round-$round.json")
    }
    if (-not $run.Passed) {
        $failures++
        $run.Client | Set-Content -LiteralPath (Join-Path $out "round-$round-failed.txt") -Encoding utf8
        Write-Host "round $round failed:`n$($run.Client -join "`n")" -ForegroundColor Red
    }
    $read = @(Read-HostProcesses 'round' $round)
    $read | ForEach-Object { $readings.Add($_) }
    Write-Host ("round {0}: {1}" -f $round, (($read | ForEach-Object { "$($_.Role) h$($_.Handles) t$($_.Threads) $($_.PrivateMB)MB" }) -join ', '))
}
$lastRound = $round - 1
if ($IdleSeconds -gt 0) {
    Start-Sleep -Seconds $IdleSeconds
    $read = @(Read-HostProcesses 'idle' $lastRound)
    $read | ForEach-Object { $readings.Add($_) }
    Write-Host ("after {0} s idle: {1}" -f $IdleSeconds, (($read | ForEach-Object { "$($_.Role) h$($_.Handles) t$($_.Threads) $($_.PrivateMB)MB" }) -join ', '))
}
$readings | Export-Csv -LiteralPath (Join-Path $out 'processes.csv') -NoTypeInformation

$result = Get-Verdicts $readings
Write-Verdicts $result
$summary = [pscustomobject]@{ kind = $Kind; rounds = $lastRound; failures = $failures; growth = $result.Verdicts; problems = $result.Problems
    started = $started; ended = Get-Date }
$summary | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $out 'summary.json') -Encoding utf8
$leaking = @($result.Verdicts | Where-Object Leaks)
"Report: $out"
if ($failures -or $leaking -or $result.Problems) {
    Write-Host "FAIL: $failures failed rounds, $($leaking.Count) processes grew or were not there to judge, $($result.Problems.Count) problems with the run" -ForegroundColor Red
    exit 1
}
"$lastRound rounds, no failures, no process grew"
