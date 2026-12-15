#!/usr/bin/env pwsh
# The portable host (rustyshine --console-host) in the lab guest. Test-Lab.ps1 covers the installed
# services; this covers the host a person starts without them, whose GPU work runs in a child
# process. The clean snapshot, the portable archive unpacked where the lab firewall rule expects
# rustyshine.exe, labclient paired through the portable panel, then the keyboard and mouse and the
# picture scenarios. The VM is turned off at the end.
#
#   pwsh -File scripts/lab/Test-LabPortable.ps1 -Zip target/package/Rustyshine-windows-x64.zip
param(
    [Parameter(Mandatory)][string]$Zip,
    [string]$Output = (Join-Path $PSScriptRoot "../../target/lab/portable-$(Get-Date -Format 'yyyyMMdd-HHmmss')"),
    [string]$Repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $Repo 'scripts/lab/LabHost.psm1') -Force
Update-LabClient
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
$labclient = Join-Path $Repo 'target/labclient/release/labclient.exe'
$results = [Collections.Generic.List[object]]::new()

function Invoke-Step([string]$Name, [scriptblock]$Body) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Write-Host "==> $Name"
    try {
        $detail = & $Body
        $results.Add([pscustomobject]@{ Step = $Name; Passed = $true; Seconds = [int]$timer.Elapsed.TotalSeconds; Detail = ($detail | Out-String).Trim() })
    } catch {
        $results.Add([pscustomobject]@{ Step = $Name; Passed = $false; Seconds = [int]$timer.Elapsed.TotalSeconds; Detail = "$_" })
        Write-Host "FAIL $Name`n$_" -ForegroundColor Red
    }
}

Invoke-Step 'restore checkpoint lab-clean' { Restore-LabCheckpoint -Name lab-clean }
Invoke-Step 'guest desktop' { Wait-LabGuest -Desktop -TimeoutSeconds 300; Install-LabTools; 'rslab desktop up' }
Invoke-Step 'portable build unpacked' {
    $zip = (Resolve-Path -LiteralPath $Zip).Path
    Copy-ToLabGuest -Path $zip -Destination 'C:\lab\builds\portable'
    Invoke-LabGuest "Expand-Archive -LiteralPath 'C:\lab\builds\portable\$(Split-Path -Leaf $zip)' -DestinationPath 'C:\Program Files' -Force; if (-not (Test-Path 'C:\Program Files\Rustyshine\rustyshine.exe')) { throw 'no rustyshine.exe' }; (Get-Item 'C:\Program Files\Rustyshine\rustyshine.exe').VersionInfo.ProductVersion"
}
Invoke-Step 'portable host started' {
    # A double-click: the filtered token. The host outlives the one-off task.
    Invoke-LabSession -Limited "Start-Process -FilePath 'C:\Program Files\Rustyshine\rustyshine.exe' -ArgumentList '--console-host' -WindowStyle Hidden; Start-Sleep -Seconds 8; Get-Process rustyshine | ForEach-Object { 'pid ' + `$_.Id + ' session ' + `$_.SessionId }"
}
Invoke-Step 'labclient paired with the portable host' {
    $pin = (Get-Random -Minimum 1000 -Maximum 9999).ToString()
    $log = Join-Path ([IO.Path]::GetTempPath()) "labclient-portable-pair-$PID.txt"
    $client = Start-Process -FilePath $labclient -ArgumentList 'pair', (Get-LabAddress), $pin -NoNewWindow -PassThru -RedirectStandardOutput $log
    try {
        Invoke-LabSession -TimeoutSeconds 90 @"
`$link = Get-Content -Raw -LiteralPath "`$env:LOCALAPPDATA\Rustyshine\panel-url"
if (`$link -notmatch '^http://127\.0\.0\.1:(\d+)/#access=(\S+)') { throw 'Unexpected portable panel link' }
`$base = "http://127.0.0.1:`$(`$Matches[1])"
`$access = @{ 'X-Rustyshine-Access' = `$Matches[2] }
`$deadline = (Get-Date).AddSeconds(60)
while ((Get-Date) -lt `$deadline) {
    `$state = Invoke-RestMethod -Uri "`$base/state" -Headers `$access
    if (`$state.pending) {
        `$headers = `$access + @{ 'X-Rustyshine-Token' = `$state.token }
        `$body = @{ id = `$state.pending; pin = '$pin' } | ConvertTo-Json
        Invoke-RestMethod -Method Post -Uri "`$base/pin" -Headers `$headers -ContentType 'application/json' -Body `$body | Out-Null
        "PIN entered for `$(`$state.pending_label)"
        exit 0
    }
    Start-Sleep -Milliseconds 300
}
throw 'No pairing request reached the portable panel'
"@
        if (-not $client.WaitForExit(30000)) { throw 'labclient did not finish pairing' }
        Get-Content -LiteralPath $log
        if ($client.ExitCode -ne 0) { throw "labclient pair exited with $($client.ExitCode)" }
    } finally {
        if (-not $client.HasExited) { $client.Kill() }
        Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    }
}
Invoke-Step 'portable: keyboard and mouse over the stream' {
    $run = Invoke-LabInputScenario -Report (Join-Path $out 'scenario-input.json')
    $failed = @($run.Checks.Keys | Where-Object { -not $run.Checks[$_] })
    if (-not $run.Passed) { throw "failed: $($failed -join ', ')`nclient:`n$($run.Client -join "`n")" }
    $run.Checks.Keys | ForEach-Object { "ok   $_" }
}
foreach ($codec in 'h264', 'hevc') {
    Invoke-Step "portable: picture over the stream, $codec" {
        $run = Invoke-LabFrameScenario -Output $out -Codec $codec
        if (-not $run.Passed) { throw "$($run.Check -join "`n")`nclient:`n$($run.Client -join "`n")" }
        Remove-Item -LiteralPath "$($run.Report).video" -ErrorAction SilentlyContinue
        $run.Check | Where-Object { $_ -match '^(ok|info)' }
    }
}
Invoke-Step 'portable host log' {
    Invoke-LabSession -Limited @'
$logs = Join-Path $env:LOCALAPPDATA 'Rustyshine\logs'
Get-ChildItem -LiteralPath $logs -File | Sort-Object LastWriteTime | ForEach-Object {
    Select-String -LiteralPath $_.FullName -Pattern 'Portable (video capture opened|capture:)|Backend frame timestamp|Capture (paused|resumed|retry)|ERROR|WARN' |
        Select-Object -Last 30 | ForEach-Object { $_.Line }
}
'@
}
Invoke-Step 'portable host stopped' {
    Invoke-LabGuest "Get-Process rustyshine -ErrorAction SilentlyContinue | Stop-Process -Force; 'stopped'"
}
Invoke-Step 'VM off' { Stop-LabVm; 'off' }

$results | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $out 'summary.json') -Encoding utf8
$results | Format-Table Step, Passed, Seconds -AutoSize | Out-Host
foreach ($result in $results) { Write-Host "--- $($result.Step)`n$($result.Detail)" }
Write-Host "Report: $out"
if ($results | Where-Object { -not $_.Passed }) { exit 1 }
