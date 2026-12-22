#!/usr/bin/env pwsh
<#
.SYNOPSIS
The commands an owner attached to a game, run by the installed host in the lab guest.

.DESCRIPTION
Adds four games to the catalog of the guest, approves them in the owner's panel and opens them with
labclient. Every command and every game writes a line with its rights and the size of the screen it
sees, so the order and the moment are read from the guest and not from the host's log:

  ordinary   the commands before the game, the game, the commands after it; the first see the
             stream's monitor, the last the guest's own screen
  again      the game of the pass before still runs: its commands run once more, it does not
  next       the device quits that game and starts another at once: the commands after the first
             come before those of the second
  elevated   the game runs as administrator, the commands around it do not
  slow       a command that does not end holds the game for 5 seconds and no longer
  lock       the device wants Windows locked when it leaves: the commands run first
  locked     the device's connection breaks and Windows is locked at once. A minute later the
             session is over, and the commands wait for the desktop to be unlocked

The UAC prompt that approves a game as administrator is answered by Windows itself for the run
(ConsentPromptBehaviorAdmin). Needs the guest prepared as for Test-Lab.ps1. Takes about 4 minutes.

  pwsh -File scripts/lab/Test-LabCommands.ps1 -Checkpoint lab-release-1.10.0 -Setup target/x/Rustyshine-Setup.exe
  ./scripts/lab/Test-LabCommands.ps1 -Pass ordinary, lock      # from pwsh: the build already in the guest
#>
[CmdletBinding()]
param(
    [ValidateSet('ordinary', 'again', 'next', 'elevated', 'slow', 'lock', 'locked')]
    [string[]]$Pass = @('ordinary', 'again', 'next', 'elevated', 'slow', 'lock', 'locked'),
    [string]$Setup,
    [string]$Checkpoint,
    [string]$Output = (Join-Path $PSScriptRoot "../../target/lab/commands-$(Get-Date -Format 'yyyyMMdd-HHmmss')")
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
Update-LabClient
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
$results = [Collections.Generic.List[object]]::new()
$folder = 'C:\lab\commands'
$powershell = 'C:\Windows\System32\WindowsPowerShell\v1.0\powershell.exe'
$consent = 'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Policies\System'
# Screen of the guest while nothing streams, and of the stream.
$own = $null
$stream = '1280x720'

if ($Checkpoint) { Restore-LabCheckpoint -Name $Checkpoint } else { Start-LabVm }
Install-LabTools
if ($Setup) {
    $build = (Resolve-Path -LiteralPath $Setup).Path
    Copy-ToLabGuest -Path $build -Destination 'C:\lab\builds\current'
    $run = Invoke-LabSession "& 'C:\lab\builds\current\$(Split-Path -Leaf $build)' setup install 2>&1 | Where-Object { `$_ -is [string] }; exit `$LASTEXITCODE" -TimeoutSeconds 900 -PassThruExitCode
    if ($run.ExitCode -ne 0) { throw "setup install exited with $($run.ExitCode)`n$($run.Output -join "`n")" }
}
if (-not (Test-LabClientPaired)) { Register-LabClient | Out-Null }

# One line for every command and game: name;administrator;screen;time.
function Get-Notes {
    @(Invoke-LabGuest "Get-Content -LiteralPath '$folder\order.txt' -ErrorAction SilentlyContinue" | ForEach-Object {
        $part = "$_".Trim() -split ';'
        if ($part.Count -eq 4) {
            [pscustomobject]@{ What = $part[0]; Admin = $part[1] -eq 'True'; Screen = $part[2]; At = [datetime]::Parse($part[3], [cultureinfo]::InvariantCulture) }
        }
    })
}

# The notes, once $Last is among them as many times as it should be or the time is up.
function Wait-Notes([string]$Last, [int]$Times = 1) {
    $until = (Get-Date).AddSeconds(20)
    do {
        $notes = @(Get-Notes)
        if (@($notes.What -eq $Last).Count -ge $Times) { return $notes }
        Start-Sleep 1
    } while ((Get-Date) -lt $until)
    $notes
}

function Clear-Notes { Invoke-LabGuest "Set-Content -LiteralPath '$folder\order.txt' -Value 'start'" | Out-Null }

function Set-LockAfter([bool]$Lock) {
    Invoke-LabPanel "foreach (`$device in `$state.clients) { Post '/profile' @{ fingerprint = `$device; profile = @{ virtual_monitor = `$true; lock_after_stream = `$$Lock } } }" | Out-Null
}

function Test-Locked { [int](Invoke-LabGuest '@(Get-Process -Name LogonUI -ErrorAction SilentlyContinue).Count' | Select-Object -Last 1) -ge 1 }

function Get-Events([string]$Since) {
    (Invoke-LabGuest "& 'C:\lab\tools\SessionProbe.ps1' -Since '$Since'" | Select-Object -Last 1 | ConvertFrom-Json).events
}

function Get-HostLog([string]$Pattern) {
    Invoke-LabGuest @"
Get-ChildItem 'C:\Users\rslab\AppData\Local\Rustyshine', 'C:\ProgramData\Rustyshine\service-logs' -Recurse -Filter '*.log' -ErrorAction SilentlyContinue |
    ForEach-Object { Get-Content -LiteralPath `$_.FullName } | Where-Object { `$_ -match '$Pattern' }
"@
}

function Invoke-Pass([string]$Kind) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    Write-Host "==> $Kind"
    $checks = [ordered]@{}
    $notes = @()
    $client = ''
    try {
        Clear-Notes
        $since = Invoke-LabGuest "(Get-Date).ToString('o')" | Select-Object -Last 1
        $title = switch ($Kind) { 'elevated' { 'CommandsAdmin' } 'slow' { 'CommandsSlow' } 'next' { 'Commands', 'CommandsNext' } default { 'Commands' } }
        if ($Kind -in 'lock', 'locked') { Set-LockAfter $true }
        $run = Invoke-LabLaunch $title -Leave:($Kind -eq 'locked')
        $client = $run.Client -join ' | '
        $checks['the stream opened'] = [bool]$run.Passed
        if ($Kind -eq 'locked') {
            Start-Sleep 12
            $checks['Windows is locked behind the device'] = Test-Locked
            # The session waits a minute for its device, then it is over.
            Start-Sleep 60
            $checks['the commands wait behind the lock screen'] = (Get-Notes).What -notcontains 'after'
            Restore-LabConsole
        }
        $notes = @(Wait-Notes 'after' ($Kind -eq 'next' ? 2 : 1))
        $by = @{}
        foreach ($note in $notes) { $by[$note.What] = $note }
        # The game takes a second to write its line, and the stream does not wait for that: only
        # its place after the commands before it is certain.
        $order = @($notes.What | Where-Object { $_ -ne 'game' }) -join ', '
        $games = @($notes.What | Where-Object { $_ -eq 'game' }).Count
        if ($Kind -eq 'slow') {
            $seconds = if ($client -match 'in ([\d.]+) s') { [double]$Matches[1] } else { 99 }
            $checks['the game started after 5 seconds'] = $order -eq 'after' -and $games -eq 1 -and $seconds -ge 4 -and $seconds -lt 9
            $checks['the log names the command that did not end'] = [bool](Get-HostLog 'ping\.exe still runs and is left alone')
        } else {
            $checks['the commands ran in their order, once'] = $order -eq ($Kind -eq 'next' ? 'before, second, after, next, after' : 'before, second, after')
            if ($Kind -ne 'next') { $checks['the first of them ran before the game'] = $games -eq 0 -or [array]::IndexOf(@($notes.What), 'game') -ge 2 }
            if ($Kind -in 'ordinary', 'elevated') { $checks['the game ran'] = $games -eq 1 }
            if ($Kind -eq 'again') { $checks['the game that still runs was not started twice'] = $games -eq 0 }
        }
        if ($Kind -eq 'lock') {
            $locked = Get-Events $since | Where-Object text -match 'Windows is locked' | Select-Object -First 1
            $checks['Windows is locked behind the device'] = [bool]$locked -and (Test-Locked)
            $checks['the commands after came before the lock'] = [bool]$locked -and [bool]$by.after -and $by.after.At.TimeOfDay -lt [timespan]::Parse($locked.at)
            Restore-LabConsole
        }
        $commands = @($notes | Where-Object What -in 'before', 'next', 'after')
        $checks['no command ran as administrator'] = $commands.Count -gt 0 -and -not ($commands | Where-Object Admin)
        if ($by.game) { $checks["the game ran $(if ($Kind -eq 'elevated') { 'as administrator' } else { 'with ordinary rights' })"] = $by.game.Admin -eq ($Kind -eq 'elevated') }
        if ($by.before) { $checks['the commands before saw the screen of the stream'] = $by.before.Screen -eq $stream }
        $checks['the commands after saw the displays put back'] = [bool]$by.after -and $by.after.Screen -eq $own
    } catch {
        $checks["$_"] = $false
    } finally {
        if ($Kind -in 'lock', 'locked') { try { Set-LockAfter $false } catch { Write-Warning "The lab profiles were not reset: $_" } }
    }
    $failed = @($checks.Keys | Where-Object { -not $checks[$_] })
    $detail = @(
        $checks.Keys | ForEach-Object { "$(if ($checks[$_]) { 'ok  ' } else { 'FAIL' }) $_" }
        # The second command is `cmd` itself and knows neither the screen nor the time.
        "info $(($notes | ForEach-Object { if ($_.Screen -eq '?') { $_.What } else { "$($_.What) $($_.Screen) $($_.At.ToString('HH:mm:ss.fff'))$(if ($_.Admin) { ' administrator' })" } }) -join '; ')"
        "info client: $client"
    )
    $detail | Out-Host
    $results.Add([pscustomobject]@{ Step = $Kind; Passed = -not $failed; Seconds = [int]$timer.Elapsed.TotalSeconds; Detail = $detail -join "`n" })
}

$prompt = [int](Invoke-LabGuest "(Get-ItemProperty -Path '$consent').ConsentPromptBehaviorAdmin" | Select-Object -Last 1)
try {
    # note.ps1 runs as a command and as the game: it writes its line and, as the game, stays.
    Invoke-LabGuest @"
New-Item -ItemType Directory -Force -Path '$folder' | Out-Null
Set-Content -LiteralPath '$folder\note.ps1' -Encoding utf8 -Value @'
param([string]`$What, [int]`$Stay)
`$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
Add-Type -AssemblyName System.Windows.Forms
`$screen = [Windows.Forms.Screen]::PrimaryScreen.Bounds
Add-Content -LiteralPath '$folder\order.txt' -Value ('{0};{1};{2}x{3};{4:HH:mm:ss.fff}' -f `$What, `$admin, `$screen.Width, `$screen.Height, (Get-Date))
Start-Sleep `$Stay
'@
Set-ItemProperty -Path '$consent' -Name ConsentPromptBehaviorAdmin -Value 0
"@ | Out-Null
    Clear-Notes
    Invoke-LabSession "& '$folder\note.ps1' own" -Limited | Out-Null
    $own = (Get-Notes | Where-Object What -eq 'own').Screen
    Set-LockAfter $false
    Invoke-LabPanel @"
`$note = 'powershell -NoProfile -ExecutionPolicy Bypass -File $folder\note.ps1'
`$second = 'cmd /c "echo second;?;?;00:00:00>>$folder\order.txt"'
function Add-Game(`$name, `$stay, `$admin, `$first) {
    `$game = @{
        name = `$name; executable = '$powershell'; working_directory = `$null; elevated = `$admin
        args = @('-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', '$folder\note.ps1', 'game', `$stay)
        before = @(`$first); after = @("`$note after")
    }
    Post '/games/save' @{ original = `$null; game = `$game }
    Post '/games/approve' @{ game = `$game }
}
Add-Game 'Commands' '45' `$false @("`$note before", `$second)
Add-Game 'CommandsNext' '1' `$false @("`$note next")
Add-Game 'CommandsAdmin' '1' `$true @("`$note before", `$second)
Add-Game 'CommandsSlow' '1' `$false @('ping -n 30 127.0.0.1', `$second)
"@ | Out-Null
    foreach ($kind in $Pass) { Invoke-Pass $kind }
} finally {
    Restore-LabConsole
    Invoke-LabGuest "Set-ItemProperty -Path '$consent' -Name ConsentPromptBehaviorAdmin -Value $prompt" | Out-Null
    try {
        Invoke-LabPanel "foreach (`$game in `$state.settings.games) { if (`$game.name -like 'Commands*') { Post '/games/remove' @{ game = `$game } } }" | Out-Null
    } catch { Write-Warning "The lab's games stayed in the catalog: $_" }
}

$summary = [pscustomobject]@{
    started = (Split-Path -Leaf $out)
    commit = (git -C (Join-Path $PSScriptRoot '../..') rev-parse --short HEAD)
    setup = $Setup
    passed = -not ($results | Where-Object { -not $_.Passed })
    steps = $results
}
$summary | ConvertTo-Json -Depth 4 | Set-Content -LiteralPath (Join-Path $out 'summary.json') -Encoding utf8
$results | Format-Table Step, Passed, Seconds -AutoSize | Out-Host
Write-Host "Report: $out"
if (-not $summary.passed) { exit 1 }
