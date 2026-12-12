#!/usr/bin/env pwsh
<#
.SYNOPSIS
Whether the link to a device pauses, how long and how often: pings twenty times a second.

.DESCRIPTION
A Wi-Fi radio that leaves its channel (to scan for networks, to listen for a screen-mirroring
peer, for Bluetooth) is away for about a tenth of a second, and its access point keeps the
packets until it is back. A stream sees that as a pause: the frames of the pause arrive
together and the picture stands for that long. A television may do this about once a second
while its traffic is light and stop when a film plays.

This script shows it without a stream. It pings the device every 50 ms and reports the answers
that came late: how long the link was away and how often. Run it while the device is idle and
nothing streams to it, then again after changing a setting of the device or of the router
(screen mirroring, scanning for nearby devices, a 5 GHz network with a strong signal).

  pwsh -File scripts/Measure-LinkPauses.ps1 -Address 192.168.1.50
  pwsh -File scripts/Measure-LinkPauses.ps1 -Address 192.168.1.50 -Seconds 120

The exit code is 0 when the link answered, with pauses or without, and 1 when it did not answer.
#>
[CmdletBinding()]
param(
    # The device: its address in the local network, as its network settings show it.
    [Parameter(Mandatory)] [string]$Address,
    [ValidateRange(5, 3600)] [int]$Seconds = 30,
    # The time between pings.
    [ValidateRange(10, 1000)] [int]$IntervalMs = 50,
    # Answers already measured, one "<ms since the start> <round trip ms or lost>" a line, instead
    # of pinging: what the tests of this script read.
    [string]$Samples
)
$ErrorActionPreference = 'Stop'
$invariant = [cultureinfo]::InvariantCulture

$answers = [Collections.Generic.List[object]]::new()
if ($Samples) {
    foreach ($line in Get-Content -LiteralPath $Samples) {
        $at, $took = $line.Trim() -split '\s+'
        if (-not $at) { continue }
        $answers.Add([pscustomobject]@{
            At = [double]::Parse($at, $invariant)
            Took = if ($took -eq 'lost') { $null } else { [double]::Parse($took, $invariant) }
        })
    }
} else {
    $ping = [Net.NetworkInformation.Ping]::new()
    $payload = [byte[]]::new(32)
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $next = 0.0
    Write-Host "Pinging $Address every $IntervalMs ms for $Seconds s..."
    while ($clock.Elapsed.TotalSeconds -lt $Seconds) {
        $at = $clock.Elapsed.TotalMilliseconds
        $took = $null
        try {
            $sent = [Diagnostics.Stopwatch]::StartNew()
            $reply = $ping.Send($Address, 1000, $payload)
            if ($reply.Status -eq [Net.NetworkInformation.IPStatus]::Success) { $took = $sent.Elapsed.TotalMilliseconds }
        } catch [Net.NetworkInformation.PingException] {
            # The address does not resolve or the network is down: counted as lost.
        }
        $answers.Add([pscustomobject]@{ At = $at; Took = $took })
        # A late answer does not make up for itself with a burst of pings.
        $next = [math]::Max($next + $IntervalMs, $clock.Elapsed.TotalMilliseconds)
        $wait = $next - $clock.Elapsed.TotalMilliseconds
        if ($wait -gt 0) { Start-Sleep -Milliseconds ([int]$wait) }
    }
    $ping.Dispose()
}

function Get-Rank([double[]]$values, [double]$share) {
    if ($values.Count -eq 0) { return $null }
    $sorted = [double[]]($values | Sort-Object)
    return $sorted[[math]::Min($sorted.Count - 1, [int][math]::Floor($share * $sorted.Count))]
}
function Format-Number($value, [string]$format = '0.0') {
    if ($null -eq $value) { return '-' }
    return ([double]$value).ToString($format, $invariant)
}

$answered = [double[]]@($answers | Where-Object { $null -ne $_.Took } | ForEach-Object { $_.Took })
$lost = $answers.Count - $answered.Count
Write-Host ("{0} pings, {1} without an answer. Round trip ms, median / p95 / max: {2} / {3} / {4}" -f
    $answers.Count, $lost, (Format-Number (Get-Rank $answered 0.5)), (Format-Number (Get-Rank $answered 0.95)),
    (Format-Number (Get-Rank $answered 1)))
if ($answered.Count -eq 0) {
    Write-Host "$Address did not answer. Is the address right, the device on, and does it answer pings at all?"
    exit 1
}

# A pause: answers that took far longer than the link's own time, one after another. Its length
# is the longest of them: the ping sent as the radio left waited for all of it.
$usual = Get-Rank $answered 0.5
$late = [math]::Max(20, 5 * $usual)
$pauses = [Collections.Generic.List[object]]::new()
$open = $null
foreach ($answer in $answers) {
    $took = if ($null -eq $answer.Took) { 1000 } else { $answer.Took }
    if ($took -ge $late) {
        if (-not $open) { $open = [pscustomobject]@{ At = $answer.At; Length = 0.0 }; $pauses.Add($open) }
        $open.Length = [math]::Max($open.Length, $took)
    } else {
        $open = $null
    }
}
$span = [math]::Max(1, ($answers[-1].At - $answers[0].At) / 1000)
if ($pauses.Count -eq 0) {
    Write-Host ("No pauses: every answer came within {0} ms." -f (Format-Number $late '0'))
    exit 0
}
$lengths = [double[]]@($pauses | ForEach-Object { $_.Length })
$gaps = [double[]]@(for ($index = 1; $index -lt $pauses.Count; $index++) { ($pauses[$index].At - $pauses[$index - 1].At) / 1000 })
Write-Host ("{0} pauses in {1} s. Length ms, median / max: {2} / {3}. Between two pauses s, median: {4}" -f
    $pauses.Count, (Format-Number $span '0'), (Format-Number (Get-Rank $lengths 0.5) '0'), (Format-Number (Get-Rank $lengths 1) '0'),
    (Format-Number (Get-Rank $gaps 0.5) '0.00'))
# Regular pauses are a radio that leaves on a schedule; a few scattered ones are ordinary Wi-Fi.
$regular = $pauses.Count -ge 5 -and $gaps.Count -ge 4 -and (Get-Rank $gaps 0.75) -le 2 * (Get-Rank $gaps 0.25)
if ($regular) {
    Write-Host ("The link pauses for about {0} ms every {1} s: the radio of the device, or of its access point, leaves the channel on a schedule." -f
        (Format-Number (Get-Rank $lengths 0.5) '0'), (Format-Number (Get-Rank $gaps 0.5) '0.0'))
} else {
    Write-Host 'The pauses come at no regular interval.'
}
exit 0
