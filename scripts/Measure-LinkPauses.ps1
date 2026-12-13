#!/usr/bin/env pwsh
<#
.SYNOPSIS
Whether the link to a device pauses, how long and how often: by pings, or through adb.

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

An Android device with network debugging on is measured through adb instead, which needs no
answer to pings: the device prints its clock about thirty times a second and this computer
notes when each line arrives. A line the radio was away for arrives late, and the lines
behind it arrive with it.

  pwsh -File scripts/Measure-LinkPauses.ps1 -Adb 192.168.1.50:5555

The exit code is 0 when the link answered, with pauses or without, and 1 when it did not answer.
#>
[CmdletBinding(DefaultParameterSetName = 'Ping')]
param(
    # The device: its address in the local network, as its network settings show it.
    [Parameter(Mandatory, ParameterSetName = 'Ping')] [string]$Address,
    # An Android device as adb names it (adb devices): measured through adb, not by pings.
    [Parameter(Mandatory, ParameterSetName = 'Adb')] [string]$Adb,
    [ValidateRange(5, 3600)] [int]$Seconds = 30,
    # The time between pings.
    [Parameter(ParameterSetName = 'Ping')] [ValidateRange(10, 1000)] [int]$IntervalMs = 50,
    # What was measured already, instead of measuring: what the tests of this script read.
    # With -Address a line is "<ms since the start> <round trip ms or lost>", with -Adb
    # "<the device's clock, s> <ms since the start when the line arrived>".
    [string]$Samples
)
$ErrorActionPreference = 'Stop'
$invariant = [cultureinfo]::InvariantCulture

$answers = [Collections.Generic.List[object]]::new()
if ($Adb) {
    # The device's clock and this computer's are not set to each other. The smallest difference
    # between a line's two times is the link at its fastest; what a line took above that is how
    # long it waited for the radio.
    $lines = [Collections.Generic.List[object]]::new()
    $read = {
        param($text, $arrived)
        $clock = 0.0
        if ([double]::TryParse(($text.Trim() -split '\s+')[0], [Globalization.NumberStyles]::Float, $invariant, [ref]$clock)) {
            $lines.Add([pscustomobject]@{ Sent = 1000 * $clock; Arrived = $arrived })
        }
    }
    if ($Samples) {
        foreach ($line in Get-Content -LiteralPath $Samples) {
            $sent, $arrived = $line.Trim() -split '\s+'
            $at = 0.0
            if ([double]::TryParse("$arrived", [Globalization.NumberStyles]::Float, $invariant, [ref]$at)) { & $read $sent $at }
        }
    } else {
        $tool = Get-Command adb -ErrorAction SilentlyContinue | Select-Object -First 1 -ExpandProperty Source
        if (-not $tool) {
            $tool = @($env:ANDROID_HOME, $env:ANDROID_SDK_ROOT, (Join-Path $env:LOCALAPPDATA 'Android/Sdk')) | Where-Object { $_ } |
                ForEach-Object { Join-Path $_ 'platform-tools/adb.exe' } | Where-Object { Test-Path -LiteralPath $_ } | Select-Object -First 1
        }
        if (-not $tool) { throw 'adb was not found: install the Android platform tools or add adb to PATH.' }
        Write-Host "Reading the clock of $Adb through adb for $Seconds s..."
        # mksh keeps the time in EPOCHREALTIME; only sleep starts a process.
        $loop = 'end=$(( ${EPOCHREALTIME%.*} + ' + $Seconds + ' )); while [ ${EPOCHREALTIME%.*} -lt $end ]; do echo $EPOCHREALTIME; sleep 0.02; done'
        $clock = [Diagnostics.Stopwatch]::StartNew()
        & $tool -s $Adb shell $loop 2>$null | ForEach-Object { & $read $_ $clock.Elapsed.TotalMilliseconds }
    }
    if ($lines.Count -lt 20) {
        Write-Host "$Adb printed nothing through adb. Is it listed by 'adb devices' as a device, and is its shell mksh?"
        exit 1
    }
    $waits = [double[]]@($lines | ForEach-Object { $_.Arrived - $_.Sent })
    $fastest = ($waits | Sort-Object)[[int][math]::Floor(0.05 * $waits.Count)]
    for ($index = 0; $index -lt $lines.Count; $index++) {
        $answers.Add([pscustomobject]@{ At = $lines[$index].Sent - $lines[0].Sent; Took = [math]::Max(0, $waits[$index] - $fastest) })
    }
} elseif ($Samples) {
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
if ($Adb) {
    Write-Host ("{0} lines, one every {1} ms. Wait above the fastest ms, median / p95 / max: {2} / {3} / {4}" -f
        $answers.Count, (Format-Number (($answers[-1].At - $answers[0].At) / [math]::Max(1, $answers.Count - 1)) '0'),
        (Format-Number (Get-Rank $answered 0.5)), (Format-Number (Get-Rank $answered 0.95)), (Format-Number (Get-Rank $answered 1)))
} else {
    Write-Host ("{0} pings, {1} without an answer. Round trip ms, median / p95 / max: {2} / {3} / {4}" -f
        $answers.Count, $lost, (Format-Number (Get-Rank $answered 0.5)), (Format-Number (Get-Rank $answered 0.95)),
        (Format-Number (Get-Rank $answered 1)))
}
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
