# Capture the Rustyshine ETW provider, or analyze a previously captured ETL.
[CmdletBinding(DefaultParameterSetName='Capture')]
param(
    [Parameter(ParameterSetName='Capture')] [ValidateRange(1,3600)] [int]$Seconds = 30,
    [Parameter(ParameterSetName='Capture')] [switch]$VideoQueue,
    [Parameter(ParameterSetName='Capture')] [switch]$VideoStages,
    [Parameter(Mandatory,ParameterSetName='Read')] [string]$Path,
    [string]$OutputDirectory = (Join-Path (Get-Location) 'measurements')
)
$ErrorActionPreference = 'Stop'
$provider = '{62db8b94-39a4-4954-a32e-23c71aefe056}'
$session = 'RustyshineInput-' + [guid]::NewGuid().ToString('N')
$dir = (New-Item -ItemType Directory -Path (Join-Path $OutputDirectory $session) -Force).FullName
if ($PSCmdlet.ParameterSetName -eq 'Capture') {
    $Path = Join-Path $dir 'input.etl'
    $keywords = if ($VideoStages) { 4 } else { 1 }
    if ($VideoQueue) { $keywords = $keywords -bor 3 }
    & logman start $session -p $provider $keywords 4 -o $Path -ets | Out-Host
    if ($LASTEXITCODE) { throw 'ETW capture could not start. Check membership in Performance Log Users.' }
    try { Start-Sleep -Seconds $Seconds } finally {
        & logman stop $session -ets | Out-Host
        if ($LASTEXITCODE) { throw "ETW session $session could not stop." }
    }
}
$raw = Join-Path $dir 'etw.csv'
& tracerpt (Get-Item -LiteralPath $Path).FullName -of CSV -o $raw -summary (Join-Path $dir 'etw-summary.txt') -y | Out-Host
if ($LASTEXITCODE) { throw 'Could not decode the ETL.' }

$groups = @{}
$stageGroups = @{}
$unresolvedGpu = @{}
$stageWriter = $null
$desktopWriter = $null
$culture = [Globalization.CultureInfo]::InvariantCulture
$samples = Join-Path $dir 'input.csv'
$writer = [IO.File]::CreateText($samples)
$queueWriter = [IO.File]::CreateText((Join-Path $dir 'video-queue.csv'))
try {
    $writer.WriteLine('generation,sequence,class,received_qpc,finished_qpc,frequency,protocol_depth,service_depth,outcome,pid,tid,elapsed_ms')
    $queueWriter.WriteLine('generation,frame,outcome,bytes,key,depth_before_send,tick_age_us,time_since_enqueue_attempt_us,source_to_ready_us,ready_to_queue_us')
    foreach ($line in [IO.File]::ReadLines($raw)) {
        if ($line -match '"RSDESKTOP1,(\d+),(\d+),(acquired|sent),(\d+),(\d+),(\d+),(\d+),(\d+)"') {
            $worker,$frame,$outcome,$present,$acquired,$at,$frequency,$accumulated = $Matches[1..8]
            if (!$desktopWriter) {
                $desktopWriter = [IO.File]::CreateText((Join-Path $dir 'desktop-updates.csv'))
                $desktopWriter.WriteLine('pid,frame,outcome,last_present_qpc,acquired_qpc,event_qpc,frequency,accumulated_frames,present_to_acquire_ms,present_to_event_ms')
            }
            $toAcquire = (([long]$acquired - [long]$present) * 1000.0 / [long]$frequency).ToString('F6',$culture)
            $toEvent = (([long]$at - [long]$present) * 1000.0 / [long]$frequency).ToString('F6',$culture)
            $desktopWriter.WriteLine("$worker,$frame,$outcome,$present,$acquired,$at,$frequency,$accumulated,$toAcquire,$toEvent")
            continue
        }
        if ($line -match '"RSSTAGE1,(\d+),(\d+),(cpu|gpu),([^,"]+),([^,"]+),([a-z]+)((?:,[a-z0-9_]+=\d+)*)"' ) {
            $processId,$frame,$domain,$source,$encoder,$outcome,$payload = $Matches[1..7]
            if (!$stageWriter) {
                $stageWriter = [IO.File]::CreateText((Join-Path $dir 'video-stages.csv'))
                $stageWriter.WriteLine('pid,frame,domain,source,encoder,outcome,stage,duration_ns')
            }
            foreach ($pair in $payload.Split(',', [StringSplitOptions]::RemoveEmptyEntries)) {
                $stage,$ns = $pair.Split('=')
                $stageWriter.WriteLine("$processId,$frame,$domain,$source,$encoder,$outcome,$stage,$ns")
                $key = "$processId,$domain,$source,$encoder,$outcome,$stage"
                if (!$stageGroups.ContainsKey($key)) { $stageGroups[$key] = [Collections.Generic.List[long]]::new() }
                $stageGroups[$key].Add([long]$ns)
                if ($domain -eq 'gpu' -and [long]$ns -eq 0) { $unresolvedGpu[$key]++ }
            }
            continue
        }
        if ($line -match '"RSQUEUE2,([0-9]+,[0-9]+,[a-z_]+,[0-9]+,[01],[0-9]+,[0-9]+,[0-9]+,[0-9]+,[0-9]+)"') {
            $queueWriter.WriteLine($Matches[1])
            continue
        }
        if ($line -match '"RSQUEUE1,([0-9]+,[0-9]+,[a-z_]+,[0-9]+,[01],[0-9]+,[0-9]+,[0-9]+)"') {
            $queueWriter.WriteLine($Matches[1] + ',,')
            continue
        }
        if ($line -notmatch '"RSINPUT1,(\d+),(\d+),([a-z]+),(\d+),(\d+),(\d+),(\d+),(\d+),([a-z_]+)"') { continue }
        $generation,$sequence,$kind,$start,$end,$frequency,$protocolDepth,$serviceDepth,$outcome = $Matches[1..9]
        $ms = ([long]$end - [long]$start) * 1000.0 / [long]$frequency
        $fields = $line.Split(',',20)
        $processId = [uint32]$fields[9].Trim()
        $threadId = [uint32]$fields[10].Trim()
        $writer.WriteLine("$generation,$sequence,$kind,$start,$end,$frequency,$protocolDepth,$serviceDepth,$outcome,$processId,$threadId,$($ms.ToString('F6',$culture))")
        $key = "$generation,$kind,$outcome"
        if (!$groups.ContainsKey($key)) { $groups[$key] = [Collections.Generic.List[double]]::new() }
        $groups[$key].Add($ms)
    }
} finally {
    $writer.Dispose()
    $queueWriter.Dispose()
    if ($stageWriter) { $stageWriter.Dispose() }
    if ($desktopWriter) { $desktopWriter.Dispose() }
}
$summary = @(foreach ($key in ($groups.Keys | Sort-Object)) {
    $generation,$kind,$outcome = $key.Split(',')
    $series = $groups[$key]
    $series.Sort()
    $row = [ordered]@{generation=$generation; class=$kind; outcome=$outcome; count=$series.Count}
    if ($outcome -ne 'received') {
        foreach ($p in 50,95,99) {
            $row["p${p}_ms"] = $series[[int][math]::Ceiling($series.Count*$p/100)-1]
        }
    }
    [pscustomobject]$row
})
ConvertTo-Json -InputObject $summary | Set-Content -LiteralPath (Join-Path $dir 'summary.json') -Encoding utf8
if ($stageGroups.Count) {
    $stageSummary = foreach ($key in ($stageGroups.Keys | Sort-Object)) {
        $processId,$domain,$source,$encoder,$outcome,$stage = $key.Split(',')
        $series = $stageGroups[$key]
        $series.Sort()
        # Equal GPU timestamps can mean a sub-tick span or an unresolved virtual GPU clock.
        $row = [ordered]@{pid=$processId; domain=$domain; source=$source; encoder=$encoder; outcome=$outcome; stage=$stage; count=$series.Count; below_resolution=[int]$unresolvedGpu[$key]}
        foreach ($p in 50,95,99) {
            $ns = $series[[int][math]::Ceiling($series.Count*$p/100)-1]
            $row["p${p}_ms"] = if ($domain -ne 'gpu' -or $ns -gt 0) { ($ns / 1000000.0).ToString('F6', $culture) }
        }
        [pscustomobject]$row
    }
    $stageSummary | Export-Csv -LiteralPath (Join-Path $dir 'video-stages-summary.csv') -NoTypeInformation -Encoding utf8
} elseif ($VideoStages) {
    Write-Warning 'No video stages recorded. Check that the capture worker supports stage tracing and produced frames during this interval.'
}
if (!$groups.Count -and !$VideoStages -and !$stageGroups.Count) { Write-Warning 'The trace contains no Rustyshine input samples.' }
Write-Output $dir
