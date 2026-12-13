#!/usr/bin/env pwsh
<#
.SYNOPSIS
The last streams of a device side by side, from the files the host keeps of every stream.

.DESCRIPTION
The host writes every stream second by second (stream-<device>-<time>.jsonl: what it sent and
what the client reported), keeps the session reports the devices send (client-<device>-<time>.jsonl)
and logs whether the stream's datagrams got their priority marks. A diagnostics archive (tray:
"Collect diagnostics...") carries all three. This script prints the newest streams of one device
in columns, so a run with an experiment off and a run with it on can be read against each other
without judging the picture by eye. When some of the streams shown carried the priority marks
(experiments.traffic_priority) and some did not, the means of the two groups follow the table.

The numbers of the network come from the client's reports, which only Rustylight with adaptive
bitrate sends. RTT and jitter are measured on the control channel, which is never marked: they
say how busy the air was, not how the video travelled.

A device's own report also says how its player took pauses of the network: the keyframes it
asked the host for and the frames it lost waiting for them. An older player does not count
these; for it the lost frames are estimated (~) as what it received less what it decoded or
dropped. Six such frames a second on a quiet screen are a keyframe a second.

  pwsh -File scripts/Compare-Streams.ps1                  # the newest archive on the desktop
  pwsh -File scripts/Compare-Streams.ps1 -Last 4 -Path C:\Users\me\Desktop\Rustyshine-diagnostics-20261212-210501.zip
  # The host's own folder, from a terminal started as administrator:
  pwsh -File scripts/Compare-Streams.ps1 -Path C:\ProgramData\Rustyshine\service-logs\network
#>
[CmdletBinding()]
param(
    # A diagnostics archive, a folder unpacked from one, or the folder the host keeps its logs in.
    # Without it: the newest Rustyshine-diagnostics-*.zip on the desktop.
    [string]$Path,
    # How many of the newest streams to show.
    [ValidateRange(1, 8)] [int]$Last = 3,
    # The device, as the file names carry it: the first 12 hex digits of its certificate
    # fingerprint. Without it: the device of the newest stream.
    [string]$Device,
    # A stream shorter than this is not a run of an experiment.
    [ValidateRange(0, 3600)] [int]$MinSeconds = 60,
    # The start of a stream is left out: the first keyframe and the bitrate settling.
    [ValidateRange(0, 600)] [int]$SkipSeconds = 10
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.IO.Compression.FileSystem
$invariant = [cultureinfo]::InvariantCulture
$named = '^(stream|client)-([0-9a-z]+)-(\d+)(?:-\d+)?\.jsonl$'

if (-not $Path) {
    $newest = Get-ChildItem -LiteralPath ([Environment]::GetFolderPath('Desktop')) -Filter 'Rustyshine-diagnostics-*.zip' -File |
        Sort-Object LastWriteTime | Select-Object -Last 1
    if (-not $newest) {
        throw 'No Rustyshine-diagnostics-*.zip on the desktop. Collect diagnostics from the tray menu, or pass -Path.'
    }
    $Path = $newest.FullName
}
$Path = (Resolve-Path -LiteralPath $Path).Path

# Every file of the source as its name and where its lines are read from.
$archive = $null
$files = if (Test-Path -LiteralPath $Path -PathType Container) {
    Get-ChildItem -LiteralPath $Path -Recurse -File | Where-Object { $_.Name -match $named -or $_.Extension -eq '.log' } |
        ForEach-Object { [pscustomobject]@{ Name = $_.Name; Source = $_.FullName } }
} else {
    $archive = [IO.Compression.ZipFile]::OpenRead($Path)
    $archive.Entries | Where-Object { $_.Name -match $named -or $_.Name -like '*.log' } |
        ForEach-Object { [pscustomobject]@{ Name = $_.Name; Source = $_ } }
}
function Read-Lines($file) {
    if ($file.Source -is [string]) { return , [IO.File]::ReadAllLines($file.Source) }
    $reader = [IO.StreamReader]::new($file.Source.Open(), [Text.Encoding]::UTF8)
    try { return , ($reader.ReadToEnd() -split "`r?`n") } finally { $reader.Dispose() }
}
# A line is one JSON object. They are parsed a thousand at a time: Windows PowerShell refuses
# a longer text, and a parse for every line of a long stream takes a while.
function Read-Records($file) {
    $lines = Read-Lines $file
    $lines = @($lines | Where-Object { $_ })
    $records = [Collections.Generic.List[object]]::new()
    for ($from = 0; $from -lt $lines.Count; $from += 1000) {
        $to = [math]::Min($from + 1000, $lines.Count) - 1
        $parsed = ConvertFrom-Json -InputObject ('[' + ($lines[$from..$to] -join ',') + ']')
        foreach ($record in $parsed) { $records.Add($record) }
    }
    return , $records
}
# An array of one zero is false to PowerShell, so emptiness is asked of the count.
function Get-Rank([double[]]$values, [double]$share) {
    if ($values.Count -eq 0) { return $null }
    $sorted = [double[]]($values | Sort-Object)
    return $sorted[[math]::Min($sorted.Length - 1, [math]::Max(0, [math]::Ceiling($share * $sorted.Length) - 1))]
}
function Get-Mean([double[]]$values) {
    if ($values.Count -eq 0) { return $null }
    return ($values | Measure-Object -Average).Average
}
function Format-Number($value, [string]$format = '0.0') {
    if ($null -eq $value) { return '-' }
    return ([double]$value).ToString($format, $invariant)
}
function Format-Three([double[]]$values) {
    if ($values.Count -eq 0) { return '-' }
    return '{0} / {1} / {2}' -f (Format-Number (Get-Rank $values 0.5)), (Format-Number (Get-Rank $values 0.95)),
        (Format-Number (Get-Rank $values 1))
}
# What the device received and showed in every minute of a stream. Its samples carry means
# since the stream started, so a minute is the difference between its ends.
function Get-Minutes($samples) {
    $from = [pscustomobject]@{ elapsed_s = 0; video_received_fps = 0; video_rendered_callback_fps = 0 }
    for ($minute = 1; $from; $minute++) {
        $to = $samples | Where-Object { $_.elapsed_s -gt $from.elapsed_s -and $_.elapsed_s -le 60 * $minute } | Select-Object -Last 1
        if (-not $to) { break }
        $took = $to.elapsed_s - $from.elapsed_s
        # The last minute counts when it is at least a quarter of one.
        if ($took -ge 15) {
            [pscustomobject]@{
                Received = ($to.video_received_fps * $to.elapsed_s - $from.video_received_fps * $from.elapsed_s) / $took
                Shown = ($to.video_rendered_callback_fps * $to.elapsed_s - $from.video_rendered_callback_fps * $from.elapsed_s) / $took
            }
        }
        $from = $to
    }
}
# A count as itself and as a rate, so streams of different lengths compare.
function Format-Rate($count, [double]$span) {
    if ($null -eq $count) { return '-' }
    return '{0} ({1}/10 min)' -f $count, (Format-Number (600 * $count / $span))
}

$runs = [Collections.Generic.List[object]]::new()
try {
    $kept = foreach ($file in $files) {
        if ($file.Name -match $named) {
            [pscustomobject]@{ File = $file; Kind = $Matches[1]; Device = $Matches[2]; Saved = [long]$Matches[3] }
        }
    }
    $streams = @($kept | Where-Object Kind -eq 'stream' | Sort-Object Saved)
    if (-not $streams) { throw "No stream-*.jsonl in $Path. The host keeps them since 1.7.0, for 14 days." }
    if (-not $Device) { $Device = $streams[-1].Device }
    $streams = @($streams | Where-Object Device -eq $Device)
    if (-not $streams) { throw "No stream of the device $Device in $Path." }
    $reports = @($kept | Where-Object { $_.Kind -eq 'client' -and $_.Device -eq $Device } | Sort-Object Saved)
    # How long every stream of the device lasted: its last line says. A report belongs to
    # the stream of its length.
    foreach ($stream in $streams) {
        $lines = Read-Lines $stream.File
        $final = @($lines | Where-Object { $_ }) | Select-Object -Last 1
        $length = if ($final) { (ConvertFrom-Json -InputObject $final).t } else { 0 }
        Add-Member -InputObject $stream -NotePropertyName Length -NotePropertyValue ([double]$length)
    }
    $read = @{}

    # What the log says about the priority marks of each stream, by the name of its timeline.
    # The lines of a stream begin with its negotiation and end with the one that names its file.
    $marks = @{}
    foreach ($file in $files | Where-Object { $_.Name -like '*.log' }) {
        $marked = [Collections.Generic.List[string]]::new()
        $refused = [Collections.Generic.List[string]]::new()
        $lines = Read-Lines $file
        foreach ($line in $lines) {
            if ($line -match 'Stream negotiated') {
                $marked.Clear(); $refused.Clear()
            } elseif ($line -match 'Stream datagrams carry a priority mark.*traffic=(\w+)') {
                $marked.Add($Matches[1].ToLowerInvariant())
            } elseif ($line -match 'Stream datagrams go without a priority mark.*traffic=(\w+)') {
                $refused.Add($Matches[1].ToLowerInvariant())
            } elseif ($line -match 'Stream timeline saved.*file="?(stream-[^" ]+\.jsonl)') {
                $marks[$Matches[1]] = [pscustomobject]@{
                    Marked = @($marked | Sort-Object -Unique -Descending)
                    Refused = @($refused | Sort-Object -Unique -Descending)
                }
                $marked.Clear(); $refused.Clear()
            }
        }
    }

    for ($index = $streams.Count - 1; $index -ge 0 -and $runs.Count -lt $Last; $index--) {
        $stream = $streams[$index]
        $records = Read-Records $stream.File
        $header = $records | Where-Object type -eq 'header' | Select-Object -First 1
        $all = @($records | Where-Object type -eq 'second')
        if (-not $header -or -not $all -or $all[-1].t -lt $MinSeconds) { continue }
        $seconds = @($all | Where-Object { $_.t -gt $SkipSeconds })
        $said = @($seconds | Where-Object { $_.client } | ForEach-Object { $_.client })
        $expected = ($said | Measure-Object expected -Sum).Sum
        $lost = ($said | Measure-Object lost -Sum).Sum
        $pipeline = @($said | Where-Object { $null -ne $_.queue_drops -or $null -ne $_.decoder_drops })
        $decoded = @($said | Where-Object { $null -ne $_.decoded -and $_.interval_ms -gt 0 })
        # Builds before 1.7.0 wrote bits per second under this name.
        $target = if ($header.bitrate_kbps -gt 1000000) { $header.bitrate_kbps / 1e6 } else { $header.bitrate_kbps / 1e3 }

        # The report the device sent after this stream: the first one of about its length that
        # the host saved after the stream ended. The device sends its reports when its launcher
        # is back, which may be after a short stream that followed; a later stream of the same
        # length that ended before the report came is its likelier owner.
        $own = $null
        foreach ($report in $reports | Where-Object { $_.Saved -ge $stream.Saved }) {
            if (-not $read.ContainsKey($report.File.Name)) { $read[$report.File.Name] = Read-Records $report.File }
            $lines = $read[$report.File.Name]
            $summary = $lines | Where-Object type -eq 'summary' | Select-Object -Last 1
            if (-not $summary -or [math]::Abs($summary.elapsed_s - $stream.Length) -ge 30) { continue }
            $rival = $streams | Where-Object {
                $_.Saved -gt $stream.Saved -and $_.Saved -le $report.Saved -and [math]::Abs($summary.elapsed_s - $_.Length) -lt 30
            }
            if ($rival) { continue }
            $samples = @($lines | Where-Object { $_.type -eq 'sample' -and $_.elapsed_s -gt $SkipSeconds })
            $audio = @($samples | Where-Object { $null -ne $_.audio_drops })
            $head = $lines | Where-Object type -eq 'header' | Select-Object -First 1
            $model = if ($head) { $head.device }
            # Frames lost while a keyframe was on its way: counted by the player, or what it
            # received less what it decoded or dropped when it is too old to count them.
            $counted = $null -ne $summary.video_skipped_frames
            $skipped = if ($counted) { $summary.video_skipped_frames }
                elseif ($null -ne $summary.video_submitted_fps -and $null -ne $summary.video_decoder_drops) {
                    [math]::Max(0, [math]::Round(($summary.video_received_fps - $summary.video_submitted_fps) * $summary.elapsed_s - $summary.video_decoder_drops))
                }
            $own = [pscustomobject]@{
                Name = if ($model) { "$($model.manufacturer) $($model.model)".Trim() } else { '' }
                # How the player hands frames to the screen: it decides how many of them the screen shows.
                Pacing = if ($head -and $head.profile) { $head.profile.pacing } else { $null }
                Received = $summary.video_received_fps
                Shown = $summary.video_rendered_callback_fps
                Reconnects = $summary.reconnect_count
                # The whole stream: these are counted from its first frame.
                Whole = [math]::Max(1, $summary.elapsed_s)
                Keyframes = $summary.video_keyframe_requests
                Waited = $summary.video_input_waits
                Skipped = $skipped
                SkippedGuess = -not $counted -and $null -ne $skipped
                # A count since the stream started: what it grew by after the skipped start.
                AudioDrops = if ($audio) { $audio[-1].audio_drops - $audio[0].audio_drops } else { $null }
                Latency = [double[]]@($samples | Where-Object { $null -ne $_.latency_ms } | ForEach-Object { $_.latency_ms })
                Minutes = @(Get-Minutes @($lines | Where-Object type -eq 'sample'))
            }
            break
        }

        $state = $marks[$stream.File.Name]
        $said_marks = if (-not $state) { '?' } else {
            $text = if ($state.Marked) { $state.Marked -join ', ' } else { 'none' }
            if ($state.Refused) { $text += ' (refused: ' + ($state.Refused -join ', ') + ')' }
            $text
        }
        # Built first: inside the arguments of a method a comma would end the argument.
        $run = [pscustomobject]@{
            Started = [DateTimeOffset]::FromUnixTimeMilliseconds([long]$header.started_unix_ms).LocalDateTime
            Length = $all[-1].t
            Host = $header.host_version
            Mode = '{0}x{1} {2} {3} {4}M' -f $header.width, $header.height, $header.fps, $header.codec, (Format-Number $target '0')
            Marks = $said_marks
            IsMarked = [bool]($state -and $state.Marked)
            Reported = $said.Count
            LossPercent = if ($expected) { 100 * $lost / $expected } else { $null }
            LossSeconds = @($said | Where-Object { $_.lost -gt 0 }).Count
            WorstSecond = Get-Rank ([double[]]@($said | Where-Object { $_.expected -gt 0 } | ForEach-Object { 100 * $_.lost / $_.expected })) 1
            Repaired = if ($said) { ($said | Measure-Object fec_recovered -Sum).Sum } else { $null }
            NetworkDrops = if ($said) { ($said | Measure-Object network_drops -Sum).Sum } else { $null }
            Rtt = [double[]]@($said | ForEach-Object { $_.rtt_ms })
            Jitter = [double[]]@($said | ForEach-Object { $_.jitter_ms })
            Decoded = Get-Mean ([double[]]@($decoded | ForEach-Object { $_.decoded * 1000 / $_.interval_ms }))
            Discarded = if ($pipeline) { ($pipeline | ForEach-Object { [int]$_.queue_drops + [int]$_.decoder_drops } | Measure-Object -Sum).Sum } else { $null }
            DecodeTime = Get-Rank ([double[]]@($said | Where-Object { $null -ne $_.decode_p95_ms } | ForEach-Object { $_.decode_p95_ms })) 0.5
            Sent = Get-Mean ([double[]]@($seconds | ForEach-Object { $_.send_fps }))
            Video = [double[]]@($seconds | ForEach-Object { $_.video_mbps })
            HostTime = Get-Rank ([double[]]@($seconds | Where-Object { $null -ne $_.p95_ms } | ForEach-Object { $_.p95_ms })) 0.5
            Span = [math]::Max(1, $all[-1].t - $SkipSeconds)
            Own = $own
        }
        $runs.Add($run)
    }
} finally {
    if ($archive) { $archive.Dispose() }
}
if (-not $runs.Count) { throw "No stream of the device $Device lasted $MinSeconds s in $Path." }
$runs.Reverse()

$rows = [ordered]@{
    'started' = { $_.Started.ToString('MM-dd HH:mm:ss', $invariant) }
    'length, min:s' = { '{0}:{1:00}' -f [math]::Floor($_.Length / 60), [math]::Floor($_.Length % 60) }
    'host' = { $_.Host }
    'asked for' = { $_.Mode }
    'priority marks' = { $_.Marks }
    '-- network, as the client reported' = $null
    'seconds reported' = { $_.Reported }
    'packets lost, %' = { Format-Number $_.LossPercent '0.000' }
    'seconds with loss' = { if ($_.Reported) { '{0} ({1} %)' -f $_.LossSeconds, (Format-Number (100 * $_.LossSeconds / $_.Reported)) } else { '-' } }
    'worst second, % lost' = { Format-Number $_.WorstSecond }
    'packets repaired by FEC' = { Format-Rate $_.Repaired $_.Span }
    'frames lost to the network' = { Format-Rate $_.NetworkDrops $_.Span }
    'RTT ms, median / p95 / max' = { Format-Three $_.Rtt }
    'jitter ms, median / p95 / max' = { Format-Three $_.Jitter }
    '-- client' = $null
    'decoded, frames/s' = { Format-Number $_.Decoded }
    'frames it discarded' = { Format-Rate $_.Discarded $_.Span }
    'decode time p95 ms, median' = { Format-Number $_.DecodeTime }
    '-- host' = $null
    'sent, frames/s' = { Format-Number $_.Sent }
    'video Mbit/s, mean / min' = { if ($_.Video.Count) { '{0} / {1}' -f (Format-Number (Get-Mean $_.Video)), (Format-Number (Get-Rank $_.Video 0)) } else { '-' } }
    'capture to sent p95 ms, median' = { Format-Number $_.HostTime }
    "-- the device's own report" = $null
    'device' = { if ($_.Own -and $_.Own.Name) { $_.Own.Name } else { '-' } }
    'frame pacing' = { if ($_.Own -and $_.Own.Pacing) { $_.Own.Pacing -replace '_', ' ' } else { '-' } }
    'received / shown, frames/s' = { if ($_.Own) { '{0} / {1}' -f (Format-Number $_.Own.Received), (Format-Number $_.Own.Shown) } else { '-' } }
    'audio packets dropped' = { if ($_.Own) { Format-Rate $_.Own.AudioDrops $_.Span } else { '-' } }
    'keyframes it asked for' = { if ($_.Own) { Format-Rate $_.Own.Keyframes $_.Own.Whole } else { '-' } }
    'frames lost waiting for them' = { if ($_.Own -and $null -ne $_.Own.Skipped) { $(if ($_.Own.SkippedGuess) { '~' }) + (Format-Rate $_.Own.Skipped $_.Own.Whole) } else { '-' } }
    'frames that waited for the decoder' = { if ($_.Own) { Format-Rate $_.Own.Waited $_.Own.Whole } else { '-' } }
    'latency probe ms, median / p95 / max' = { if ($_.Own) { Format-Three $_.Own.Latency } else { '-' } }
    'reconnects' = { if ($_.Own) { Format-Number $_.Own.Reconnects '0' } else { '-' } }
}
$width = 2 + ($runs | ForEach-Object { foreach ($row in $rows.Values) { if ($row) { "$($_ | ForEach-Object $row)".Length } } } | Measure-Object -Maximum).Maximum
$label = 2 + ($rows.Keys | Measure-Object Length -Maximum).Maximum
Write-Host "Device $Device, the first $SkipSeconds s of each stream left out. $Path"
foreach ($name in $rows.Keys) {
    if (-not $rows[$name]) { Write-Host "`n$name"; continue }
    $line = $name.PadRight($label)
    foreach ($run in $runs) { $line += "$($run | ForEach-Object $rows[$name])".PadLeft($width) }
    Write-Host $line
}
if (-not ($runs | Where-Object Reported)) {
    Write-Host "`nThe client reported nothing about the network: it is not Rustylight, or adaptive bitrate is off for this device."
}
if ($runs | Where-Object Marks -eq '?') {
    Write-Host "`n?: the log that covers the stream is not in the source, so its priority marks are unknown."
}
if ($runs | Where-Object { $_.Own -and $_.Own.SkippedGuess }) {
    Write-Host "`n~: the player is too old to count these frames; the figure is what it received less what it decoded or dropped."
}

# The picture minute by minute. A device that shows fewer frames than it receives drops them at
# its screen, and it may do so for minutes on end and then stop: a mean of the stream hides that.
if ($runs | Where-Object { $_.Own -and $_.Own.Minutes }) {
    Write-Host "`nFrames a second the device received and showed, minute by minute"
    foreach ($run in $runs | Where-Object { $_.Own -and $_.Own.Minutes }) {
        $started = $run.Started.ToString('MM-dd HH:mm:ss', $invariant)
        Write-Host ('{0}  received {1}' -f $started, (($run.Own.Minutes | ForEach-Object { '{0,2}' -f [math]::Round($_.Received) }) -join ' '))
        Write-Host ('{0}  shown    {1}' -f (' ' * $started.Length), (($run.Own.Minutes | ForEach-Object { '{0,2}' -f [math]::Round($_.Shown) }) -join ' '))
    }
}

# Runs with the marks against runs without, when the streams shown have both.
$with = @($runs | Where-Object IsMarked)
$without = @($runs | Where-Object { -not $_.IsMarked -and $_.Marks -ne '?' })
if ($with -and $without) {
    $measures = [ordered]@{
        'packets lost, %' = { $_.LossPercent }
        'seconds with loss, %' = { if ($_.Reported) { 100 * $_.LossSeconds / $_.Reported } }
        'packets repaired by FEC /10 min' = { if ($null -ne $_.Repaired) { 600 * $_.Repaired / $_.Span } }
        'frames lost to the network /10 min' = { if ($null -ne $_.NetworkDrops) { 600 * $_.NetworkDrops / $_.Span } }
        'frames the client discarded /10 min' = { if ($null -ne $_.Discarded) { 600 * $_.Discarded / $_.Span } }
        'audio packets dropped /10 min' = { if ($_.Own -and $null -ne $_.Own.AudioDrops) { 600 * $_.Own.AudioDrops / $_.Span } }
        'frames lost waiting for keyframes /10 min' = { if ($_.Own -and $null -ne $_.Own.Skipped) { 600 * $_.Own.Skipped / $_.Own.Whole } }
        'video Mbit/s, mean' = { Get-Mean $_.Video }
        'RTT p95 ms (control channel, unmarked)' = { Get-Rank $_.Rtt 0.95 }
    }
    $label = 2 + ($measures.Keys | Measure-Object Length -Maximum).Maximum
    Write-Host "`nMean of the runs: $($without.Count) without the marks -> $($with.Count) with them"
    foreach ($name in $measures.Keys) {
        $before = Get-Mean ([double[]]@($without | ForEach-Object $measures[$name] | Where-Object { $null -ne $_ }))
        $after = Get-Mean ([double[]]@($with | ForEach-Object $measures[$name] | Where-Object { $null -ne $_ }))
        Write-Host ('{0}{1,10} -> {2}' -f $name.PadRight($label), (Format-Number $before '0.00'), (Format-Number $after '0.00'))
    }
}
