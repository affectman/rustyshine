[CmdletBinding(DefaultParameterSetName='ProcessName')]
param(
    [Parameter(Mandatory)] [ValidateSet('Rustyshine','Sunshine')] [string]$Server,
    [Parameter(Mandatory)] [ValidateSet('2560x1600-120-HEVC','1440p120-HEVC','1080p60-H264')] [string]$Mode,
    [Parameter(Mandatory)] [string]$Scene,
    [Parameter(Mandatory, ParameterSetName='ProcessName')] [string]$GameProcess,
    [Parameter(Mandatory, ParameterSetName='ProcessId')] [ValidateRange(1,2147483647)] [int]$GamePid,
    [string]$Client = 'Moonlight macOS',
    [ValidateRange(1,1000)] [int]$Run = 1,
    [ValidateRange(1,250)] [int]$BitrateMbps = 30,
    [ValidateRange(1,3600)] [int]$Seconds = 300,
    [string]$PresentMon,
    [int]$GpuIndex = 0,
    [string]$OutputDirectory = (Join-Path (Get-Location) 'measurements'),
    [string]$PanelLinkFile,
    [string]$MoonlightLog
)
$ErrorActionPreference = 'Stop'
if ($PSCmdlet.ParameterSetName -eq 'ProcessId') {
    $game = (Get-Process -Id $GamePid).ProcessName
} else {
    $game = [IO.Path]::GetFileNameWithoutExtension($GameProcess)
    $matchesByName = @(Get-Process -Name $game -ErrorAction SilentlyContinue)
    if (!$matchesByName.Count) { throw "No running game process named '$game'." }
    if ($matchesByName.Count -gt 1) {
        throw "Multiple processes match '$game' (PIDs $($matchesByName.Id -join ', ')). Specify -GamePid."
    }
    $GamePid = $matchesByName[0].Id
}
if (!$PresentMon) {
    $candidate = Get-Command PresentMon.exe -ErrorAction SilentlyContinue
    $PresentMon = if ($candidate) { $candidate.Source } else { Join-Path $env:ProgramFiles 'NVIDIA Corporation/FrameViewSDK/bin/PresentMon_x64.exe' }
}

$smi = (Get-Command nvidia-smi.exe -CommandType Application -ErrorAction SilentlyContinue).Source
if (!$smi) { Write-Warning 'nvidia-smi is unavailable. GPU and NVENC utilization will be blank.' }
$reportedSmiFailure = $false
# Sample all matching processes. A desktop switch can replace the capture and input workers.
function Get-HostSample {
    $sample = @{}
    foreach ($p in (Get-Process -Name $Server -ErrorAction SilentlyContinue)) {
        $sample[$p.Id] = [pscustomobject]@{ cpu=$p.CPU; started=$p.StartTime }
    }
    $sample
}
function Get-HostRole([int]$ProcessId) {
    if ($Server -ne 'Rustyshine') { return $Server }
    $process = Get-CimInstance Win32_Process -Filter "ProcessId=$ProcessId" -Property CommandLine -ErrorAction SilentlyContinue
    if (!$process.CommandLine) { return 'unknown' }
    if ($process.CommandLine -match ' --(network-service|console-service|session-input|owner-panel|console-worker (?:owner|locked))(?:\s|$)') { return $Matches[1] }
    return 'standalone'
}
function Get-StreamSample([string]$LinkFile) {
    if (!$LinkFile -or !(Test-Path -LiteralPath $LinkFile)) { return }
    try {
        $uri = [uri](Get-Content -LiteralPath $LinkFile -Raw).Trim()
        if ($uri.Scheme -ne 'http' -or $uri.Host -ne '127.0.0.1' -or
            $uri.Fragment -notmatch '^#access=([a-f0-9]{32})$') { return }
        $headers = @{ 'X-Rustyshine-Access' = $Matches[1] }
        $state = Invoke-RestMethod -Uri ([uri]::new($uri, '/state')) -Headers $headers -TimeoutSec 3 -MaximumRedirection 0
        if ($state.session.active) {
            $state.session | Select-Object width,height,fps,codec,encoder,bitrate,fec_percent,metrics,production,audio_metrics
        }
    } catch { Write-Warning 'The active host session could not be sampled.' }
}
$lastHost = Get-HostSample
if (!$lastHost.Count) { throw "No running $Server process found." }
$roles = @{}
foreach ($id in $lastHost.Keys) { $roles[$id] = Get-HostRole $id }
$primary = @($lastHost.Keys | Sort-Object | Where-Object { $roles[$_] -eq 'network-service' })
if (!$primary.Count) { $primary = @($lastHost.Keys | Sort-Object) }
$hostSha = $null
try {
    $exePath = (Get-Process -Id $primary[0] -ErrorAction Stop).Path
    if (!$exePath) { $exePath = (Get-CimInstance Win32_Process -Filter "ProcessId=$($primary[0])").ExecutablePath }
    if ($exePath) {
        $exeStream = [IO.File]::OpenRead($exePath)
        $sha = [Security.Cryptography.SHA256]::Create()
        try { $hostSha = [BitConverter]::ToString($sha.ComputeHash($exeStream)).Replace('-', '') }
        finally { $sha.Dispose(); $exeStream.Dispose() }
    }
} catch { Write-Warning "The executable hash is unavailable for this run: $($_.Exception.Message)" }
if (!$PanelLinkFile -and $Server -eq 'Rustyshine') {
    $linkName = if ($roles[$primary[0]] -eq 'network-service') { 'service-panel-url' } else { 'panel-url' }
    $PanelLinkFile = Join-Path $env:LOCALAPPDATA "Rustyshine/$linkName"
}
$culture = [Globalization.CultureInfo]::InvariantCulture
$logicalCores = [Environment]::ProcessorCount
$runId = [guid]::NewGuid().ToString('N').Substring(0,8)
$dir = (New-Item -ItemType Directory -Force -Path (Join-Path $OutputDirectory "$(Get-Date -Format yyyyMMdd-HHmmss)-$Server-$Mode-$Run-$runId")).FullName
$start = [DateTime]::UtcNow
$summaryPath = Join-Path $dir 'summary.json'
$summary = [ordered]@{host_sha256=$hostSha; requested_mode=$Mode; host_session=$null;
    client_metrics=$null; frame_intervals=0; host_measurement='running'}
$summary | ConvertTo-Json | Set-Content -Encoding UTF8 $summaryPath
@{started_utc=$start.ToString('o'); server=$Server; client=$Client; mode=$Mode; scene=$Scene; run=$Run;
  game_process=$game; game_pid=$gamePid; host_pid=$primary[0]; host_pids=@($lastHost.Keys); gpu_index=$GpuIndex;
  bitrate_mbps=$BitrateMbps; requested_seconds=$Seconds; installed_exe_sha256=$hostSha} |
    ConvertTo-Json | Set-Content -Encoding UTF8 (Join-Path $dir 'run.json')
$frames = Join-Path $dir 'frames.csv'
$arguments = @('--process_id', $gamePid, '--output_file', ('"{0}"' -f $frames), '--session_name', "Rustyshine-$runId",
               '--no_console_stats', '--timed', $Seconds, '--terminate_after_timed')
$trace = $null
try {
    if (Test-Path -LiteralPath $PresentMon) {
        $trace = Start-Process -FilePath $PresentMon -ArgumentList $arguments -WindowStyle Hidden -PassThru `
            -RedirectStandardError (Join-Path $dir 'presentmon-errors.txt') -RedirectStandardOutput (Join-Path $dir 'presentmon.txt')
    }
    $clock = [Diagnostics.Stopwatch]::StartNew()
    $statsPath = Join-Path $dir 'host.csv'
    $lastTime = 0.0
    $lastHost = Get-HostSample
    $lastGame = (Get-Process -Id $gamePid).CPU
    while ($clock.Elapsed.TotalSeconds -lt $Seconds) {
        Start-Sleep -Milliseconds 900
        $time = $clock.Elapsed.TotalSeconds
        $hostSample = Get-HostSample
        $gameCpu = (Get-Process -Id $gamePid).CPU
        $gpuPct = $null
        $nvencPct = $null
        if ($smi) {
            $gpu = & $smi -i $GpuIndex --query-gpu=utilization.gpu,utilization.encoder --format=csv,noheader,nounits
            if ($LASTEXITCODE -eq 0 -and $gpu -is [string] -and $gpu -match '^\s*([^,]+),\s*([^,]+)\s*$') {
                $utilization, $encoderUtilization = $Matches[1].Trim(), $Matches[2].Trim()
                if ($utilization -match '^\d+$') { $gpuPct = $utilization }
                if ($encoderUtilization -match '^\d+$') { $nvencPct = $encoderUtilization }
            } elseif (!$reportedSmiFailure) {
                Write-Warning 'nvidia-smi could not sample GPU and NVENC utilization. Missing values will be blank.'
                $reportedSmiFailure = $true
            }
        }
        $factor = 100 / (($time - $lastTime) * $logicalCores)
        $total = 0.0
        $complete = $hostSample.Count -gt 0 -and $hostSample.Count -eq $lastHost.Count
        foreach ($id in $hostSample.Keys) {
            $current = $hostSample[$id]
            $previous = $lastHost[$id]
            $pct = $null
            if (!$previous -or $previous.started -ne $current.started) { $roles[$id] = Get-HostRole $id }
            elseif ($null -ne $current.cpu -and $null -ne $previous.cpu -and $current.cpu -ge $previous.cpu) {
                $pct = ($current.cpu-$previous.cpu)*$factor
                $total += $pct
            }
            if ($null -eq $pct) { $complete = $false }
            [pscustomobject]@{elapsed_seconds=$time.ToString('F3',$culture); pid=$id; role=$roles[$id];
                cpu_pct=if ($null -ne $pct) { $pct.ToString('F2',$culture) }} |
                Export-Csv -Path (Join-Path $dir 'processes.csv') -NoTypeInformation -Append
        }
        [pscustomobject]@{utc=[DateTime]::UtcNow.ToString('o'); elapsed_seconds=$time.ToString('F3',$culture);
            host_cpu_pct=if ($complete) { $total.ToString('F2',$culture) };
            game_cpu_pct=(($gameCpu-$lastGame)*$factor).ToString('F2',$culture);
            gpu_pct=$gpuPct; nvenc_pct=$nvencPct} | Export-Csv -Path $statsPath -NoTypeInformation -Append
        $lastTime=$time
        $lastHost=$hostSample
        $lastGame=$gameCpu

    }
    if ($Server -eq 'Rustyshine') { $summary.host_session = Get-StreamSample $PanelLinkFile }
    $rows = @()
    if ($trace -and $trace.WaitForExit(15000) -and $trace.ExitCode -eq 0 -and (Test-Path $frames)) {
        $rows = @(Import-Csv $frames)
        if ($rows.Count -and $rows[0].PSObject.Properties['SwapChainAddress']) {
            $rows = @(( $rows | Group-Object SwapChainAddress | Sort-Object Count -Descending | Select-Object -First 1 ).Group)
        }
    }
    $intervals = @($rows | ForEach-Object {
        $value = if ($_.MsBetweenPresents) { $_.MsBetweenPresents } elseif ($_.CPUFrameTime) { $_.CPUFrameTime } else { $_.FrameTime }
        $ms = 0.0
        if ([double]::TryParse($value,[Globalization.NumberStyles]::Float,$culture,[ref]$ms) -and $ms -gt 0) { $ms }
    } | Sort-Object)
    $summary.frame_intervals = $intervals.Count
    if (!$intervals.Count) {
        $reason = if (!$trace) { 'PresentMon CLI not found; supply -PresentMon.' }
            elseif ($trace.HasExited -and $trace.ExitCode) { "PresentMon exit $($trace.ExitCode); check ETW permissions and the CLI logs." }
            else { 'No frame intervals for the selected game process.' }
        $summary.frame_metrics_unavailable = $reason
        Write-Warning $reason
    } else {
        $summary.fps_from_mean_interval = [math]::Round(1000 / ($intervals | Measure-Object -Average).Average,2)
        foreach ($p in 50,95,99) { $summary["frame_interval_p${p}_ms"]=$intervals[[math]::Ceiling($p * $intervals.Count / 100) - 1] }
    }
    $summary.host_measurement = 'finished'
    $summary | ConvertTo-Json -Depth 6 | Set-Content -Encoding UTF8 $summaryPath
    if ($MoonlightLog) {
        & python (Join-Path $PSScriptRoot 'moonlight_report.py') $dir --client-log $MoonlightLog
        if ($LASTEXITCODE) { throw "Client evidence failed or is incomplete. See $dir/summary.json" }
    }
    Write-Output $dir
} catch {
    if ($summary.host_measurement -eq 'running') {
        $summary.host_measurement = 'interrupted'
        $summary | ConvertTo-Json -Depth 6 | Set-Content -Encoding UTF8 $summaryPath
    }
    throw
} finally {
    if ($trace) {
        if (!$trace.HasExited) { $trace.Kill(); $trace.WaitForExit() }
        $trace.Dispose()
    }
}
