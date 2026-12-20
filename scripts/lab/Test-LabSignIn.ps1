#!/usr/bin/env pwsh
<#
.SYNOPSIS
Sign in to Windows through the stream and lock it under a running stream, in the lab guest.

.DESCRIPTION
Each pass streams Desktop with the virtual monitor on, types the password of the lab user through
the stream and checks in the guest what happened:

  move            the user's session is disconnected first, so the stream opens on the sign-in
                  screen of a console session without a user, and signing in moves the console
                  to the user's session - what closing RDP leads to
  lock            the lock screen of the user's own console session
  lock-in-stream  the desktop is locked while the stream runs; the same stream goes on to the
                  lock screen and back to the desktop
  lock-after      the device asks for Windows to be locked when it leaves (lock_after_stream in
                  its profile), streams the desktop and disconnects; the desktop must be locked
                  behind it, and the next stream signs in through that lock screen

A pass fails when the host ends the stream, the user does not get the console back, the desktop
does not open on the stream's monitor, or the stream leased more than one monitor.

The lab user's password is random and known to nobody, so the script sets a temporary one and
gives the account a new random one at the end (Initialize-LabGuest.ps1).

  pwsh -File scripts/lab/Test-LabSignIn.ps1                       # the default: the monitor is already on the sign-in screen
  pwsh -File scripts/lab/Test-LabSignIn.ps1 -WithoutSignInMonitor # experiments.sign_in_monitor off: the monitor comes with the desktop
  pwsh -File scripts/lab/Test-LabSignIn.ps1 -WithoutGuestMonitor  # the guest has no display of its own, like a PC with its monitor off
#>
[CmdletBinding()]
param(
    [ValidateSet('move', 'lock', 'lock-in-stream', 'lock-after')][string[]]$Pass = @('move', 'lock', 'lock-in-stream', 'lock-after'),
    # No monitor on a sign-in screen that the console leaves at sign-in.
    [switch]$WithoutSignInMonitor,
    # The other displays go dark while the stream runs.
    [switch]$Exclusive,
    # Disable the guest's Hyper-V display for the run.
    [switch]$WithoutGuestMonitor,
    [int]$Rounds = 1,
    [string]$Output = (Join-Path $PSScriptRoot "../../target/lab/signin-$(Get-Date -Format 'yyyyMMdd-HHmmss')")
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
Update-LabClient
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
$client = Join-Path $PSScriptRoot '../../target/labclient/release/labclient.exe'
$stream = '1280x720'
$results = [Collections.Generic.List[object]]::new()

# Calls to the owner's panel run on the lab user's desktop, where its access key lives.
function Invoke-Panel([string]$Body) {
    Invoke-LabSession @"
`$link = Get-Content -Raw -LiteralPath "`$env:LOCALAPPDATA\Rustyshine\service-panel-url"
if (`$link -notmatch '^http://127\.0\.0\.1:(\d+)/#access=(\S+)') { throw 'Unexpected owner panel link' }
`$base = "http://127.0.0.1:`$(`$Matches[1])"
`$access = @{ 'X-Rustyshine-Access' = `$Matches[2] }
`$state = Invoke-RestMethod -Uri "`$base/state" -Headers `$access
`$headers = `$access + @{ 'X-Rustyshine-Token' = `$state.token }
function Post(`$path, `$body) {
    Invoke-RestMethod -Method Post -Uri "`$base`$path" -Headers `$headers -ContentType 'application/json' -Body (`$body | ConvertTo-Json) | Out-Null
}
$Body
"@
}

function Set-Profiles([bool]$Virtual, [bool]$Dark, [bool]$LockAfter = $false) {
    Invoke-Panel "foreach (`$device in `$state.clients) { Post '/profile' @{ fingerprint = `$device; profile = @{ virtual_monitor = `$$Virtual; exclusive = `$$Dark; lock_after_stream = `$$LockAfter } } }" | Out-Null
}

function Set-GuestDisplay([bool]$Enabled) {
    $verb = if ($Enabled) { 'Enable-PnpDevice' } else { 'Disable-PnpDevice' }
    Invoke-LabGuest "Get-PnpDevice -Class Display | Where-Object FriendlyName -eq 'Microsoft Hyper-V Video' | $verb -Confirm:`$false; Start-Sleep 4" | Out-Null
}

function Get-Probe([string]$Since) {
    Invoke-LabGuest "& '$('C:\lab\tools')\SessionProbe.ps1' -Since '$Since'" | Select-Object -Last 1 | ConvertFrom-Json
}

# The sign-in screen and the desktop as Rustyshine named them when it opened their capture.
function Get-Captures($Probe) {
    foreach ($event in $Probe.events) {
        if ($event.text -match 'Console capture opened: (?<screen>.+?) · (?<mode>\d+×\d+)') {
            [pscustomobject]@{
                at = $event.at
                desktop = $Matches.screen -like '\\.\DISPLAY*'
                mode = $Matches.mode -replace '×', 'x'
            }
        }
    }
}

function Invoke-Pass([string]$Kind, [int]$Round) {
    $name = "$Kind, round $Round"
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Write-Host "==> $name"
    try {
        $since = Invoke-LabGuest "(Get-Date).ToString('o')" | Select-Object -Last 1
        $env:LABCLIENT_WATCH_SECONDS = '14'
        $env:LABCLIENT_WAIT_SECONDS = '0'
        # What a pass checks besides the sign-in itself.
        $before = [ordered]@{}
        switch ($Kind) {
            'lock-after' {
                # As for 'lock': the lock screen gets the monitor once its session has held the
                # console for 15 s.
                Invoke-LabGuest 'Start-Sleep 16' | Out-Null
                Set-Profiles $true ([bool]$Exclusive) $true
                $left = Invoke-LabLaunch
                # The lock waits for the displays to come back.
                Start-Sleep 12
                $behind = Get-Probe $since
                $shown = Invoke-LabGuest '@(Get-Process -Name LogonUI -ErrorAction SilentlyContinue).Count' | Select-Object -Last 1
                $before['the stream before the lock opened'] = [bool]$left.Passed
                $before['the host locked Windows behind the device'] = [bool]($behind.events | Where-Object text -match 'Windows is locked')
                $before['the lock screen is up'] = [int]$shown -ge 1
                $before['the displays came back before the lock'] = -not $behind.journal -and $behind.monitors -eq 0
                # The checks below are about the stream that signs in. It has to leave the
                # desktop open for whatever runs next, so the wish is taken back while it
                # streams: the owner's panel answers only on an unlocked desktop.
                $env:LABCLIENT_WATCH_SECONDS = '34'
                $since = Invoke-LabGuest "(Get-Date).ToString('o')" | Select-Object -Last 1
            }
            'move' { Invoke-LabGuest 'tsdiscon.exe 1; Start-Sleep 6' | Out-Null }
            # A lock screen gets the monitor once its session has held the console for 15 s.
            'lock' { Invoke-LabGuest 'Start-Sleep 16' | Out-Null; Invoke-LabSession 'rundll32.exe user32.dll,LockWorkStation' | Out-Null; Start-Sleep 4 }
            # The client holds the password back until the desktop is locked under it.
            'lock-in-stream' { $env:LABCLIENT_WAIT_SECONDS = '12' }
        }
        $report = Join-Path $out "$Kind-$Round.json"
        $log = Join-Path $out "$Kind-$Round.txt"
        $run = Start-Process -FilePath $client -ArgumentList 'scenario', (Get-LabAddress), 'login', $report `
            -NoNewWindow -PassThru -RedirectStandardOutput $log
        try {
            if ($Kind -eq 'lock-in-stream') {
                Start-Sleep 5
                Invoke-LabSession 'rundll32.exe user32.dll,LockWorkStation' | Out-Null
            }
            if ($Kind -eq 'lock-after') {
                # The panel comes back with the desktop, once the password is in.
                $takenBack = $false
                $until = (Get-Date).AddSeconds(28)
                while (-not $takenBack -and -not $run.HasExited -and (Get-Date) -lt $until) {
                    try { Set-Profiles $true ([bool]$Exclusive) $false; $takenBack = $true } catch { Start-Sleep 2 }
                }
                $before['the wish was taken back during the stream'] = $takenBack
            }
            if (-not $run.WaitForExit(120000)) { throw 'labclient did not finish' }
        } finally {
            if (-not $run.HasExited) { $run.Kill() }
        }
        Start-Sleep 3
        $probe = Get-Probe $since
        $probe | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $out "$Kind-$Round-guest.json") -Encoding utf8
        $captures = @(Get-Captures $probe)
        $signIn = @($captures | Where-Object { -not $_.desktop })
        $desktop = @($captures | Where-Object desktop)
        # With the monitor on a sign-in screen the console leaves, the password is typed at the
        # stream's resolution. Without it only the lock screen of the user's own session is.
        $crisp = $Kind -ne 'move' -or -not $WithoutSignInMonitor
        $checks = [ordered]@{}
        foreach ($check in $before.Keys) { $checks[$check] = $before[$check] }
        $checks['the stream survived'] = $run.ExitCode -eq 0
        $checks['the user holds the console'] = $probe.console_user -eq 'rslab'
        $checks['the desktop opened on the stream monitor'] = $desktop.Count -ge 1 -and $desktop[-1].mode -eq $stream
        $checks['one monitor for the whole stream'] = $probe.leases -eq 1
        $checks['the monitor left with the stream'] = $probe.monitors -eq 0
        $checks['the display journal was applied'] = -not $probe.journal
        if ($Kind -eq 'lock-after') {
            # The profile is read when the device leaves: with the wish taken back, the
            # desktop stays open behind the stream that signed in.
            $shown = Invoke-LabGuest '@(Get-Process -Name LogonUI -ErrorAction SilentlyContinue).Count' | Select-Object -Last 1
            $checks['the desktop stayed open once the wish was taken back'] = [int]$shown -eq 0
        }
        if ($signIn.Count) {
            $checks["the sign-in screen came $(if ($crisp) { 'at the stream resolution' } else { 'as Windows shows it' })"] =
                ($signIn[-1].mode -eq $stream) -eq $crisp
        } else {
            $checks['the sign-in screen was streamed'] = $false
        }
        $failed = @($checks.Keys | Where-Object { -not $checks[$_] })
        $detail = @(
            $checks.Keys | ForEach-Object { "$(if ($checks[$_]) { 'ok  ' } else { 'FAIL' }) $_" }
            "info captures: $(($captures | ForEach-Object { "$($_.at) $(if ($_.desktop) { 'desktop' } else { 'sign-in' }) $($_.mode)" }) -join '; ')"
            "info client: $((Get-Content -LiteralPath $log | Select-Object -Last 3) -join ' | ')"
        )
        $results.Add([pscustomobject]@{ Step = $name; Passed = -not $failed; Seconds = [int]$timer.Elapsed.TotalSeconds; Detail = $detail -join "`n" })
        $detail | Out-Host
    } catch {
        $results.Add([pscustomobject]@{ Step = $name; Passed = $false; Seconds = [int]$timer.Elapsed.TotalSeconds; Detail = "$_" })
        Write-Host "FAIL $name`n$_" -ForegroundColor Red
    }
}

Start-LabVm
Install-LabTools
$alphabet = [char[]]'abcdefghijkmnopqrstuvwxyz23456789'
$bytes = [byte[]]::new(20)
[Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
$env:LABCLIENT_PASSWORD = -join ($bytes | ForEach-Object { $alphabet[$_ % $alphabet.Length] })
try {
    Invoke-LabGuest "Set-LocalUser -Name rslab -Password (ConvertTo-SecureString '$env:LABCLIENT_PASSWORD' -AsPlainText -Force)" | Out-Null
    Invoke-Panel "Post '/settings/experiments' @{ sign_in_monitor = `$$(-not $WithoutSignInMonitor) }" | Out-Null
    Set-Profiles $true ([bool]$Exclusive)
    if ($WithoutGuestMonitor) { Set-GuestDisplay $false }
    foreach ($round in 1..$Rounds) {
        foreach ($kind in $Pass) { Invoke-Pass $kind $round }
    }
} finally {
    Remove-Item Env:LABCLIENT_PASSWORD, Env:LABCLIENT_WATCH_SECONDS, Env:LABCLIENT_WAIT_SECONDS -ErrorAction SilentlyContinue
    if ($WithoutGuestMonitor) { Set-GuestDisplay $true }
    # A pass that failed half way may have left the user's session off the console, or on it
    # behind the lock screen. SYSTEM attaches a session to the console without its password:
    # a locked one is taken off first.
    Invoke-LabGuest "schtasks.exe /create /tn rs-console /tr 'tscon.exe 1 /dest:console' /sc once /st 00:00 /ru SYSTEM /f | Out-Null; if (Get-Process -Name LogonUI -ErrorAction SilentlyContinue) { tsdiscon.exe 1; Start-Sleep 4 }; if (-not (quser.exe 2>`$null | Select-String '\sconsole\s.*Active')) { schtasks.exe /run /tn rs-console | Out-Null; Start-Sleep 5 }; schtasks.exe /delete /tn rs-console /f | Out-Null" -PassThruExitCode | Out-Null
    try {
        Invoke-Panel "Post '/settings/experiments' @{ sign_in_monitor = `$true }" | Out-Null
        Set-Profiles $false $false
    } catch { Write-Warning "The lab profiles were not reset: $_" }
    Invoke-LabGuest "& 'C:\lab\tools\Initialize-LabGuest.ps1'" | Out-Null
}

$summary = [pscustomobject]@{
    started = (Split-Path -Leaf $out)
    commit = (git -C (Join-Path $PSScriptRoot '../..') rev-parse --short HEAD)
    sign_in_monitor = -not $WithoutSignInMonitor
    exclusive = [bool]$Exclusive
    without_guest_monitor = [bool]$WithoutGuestMonitor
    passed = -not ($results | Where-Object { -not $_.Passed })
    steps = $results
}
$summary | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $out 'summary.json') -Encoding utf8
$results | Format-Table Step, Passed, Seconds -AutoSize | Out-Host
Write-Host "Report: $out"
if (-not $summary.passed) { exit 1 }
