<#
.SYNOPSIS
Run the Rustyshine lab: install a build in the lab guest if asked, check the gamepad driver
on the lab user's desktop and play the end-to-end scenarios over a real stream: all three
controllers, keyboard, mouse and Unicode text into a window on the desktop, and the picture:
a known pattern decoded from the stream and the time from a key press to the frame showing it.
Then the same keyboard, mouse and picture through the real Rustylight player: its keyboard map,
pointer modes, decoder and presentation, with its session report.

.DESCRIPTION
Needs the lab guest prepared once with Initialize-LabGuest.ps1 (see README.md here), the
Rustylight checkout next to this one and the lab tools built (labclient, from
scripts/lab/client, is built by the run itself):

  cargo build --release -p rustyshine-vgamepad-lab --manifest-path drivers/vgamepad/Cargo.toml --target-dir target/vgamepad
  cargo build --release -p rustylight            # in the Rustylight checkout, for the player steps

  pwsh -File scripts/lab/Test-Lab.ps1                         # the build already in the guest
  pwsh -File scripts/lab/Test-Lab.ps1 -Setup target/preview-x/Rustyshine-Setup.exe
  pwsh -File scripts/lab/Test-Lab.ps1 -Checkpoint clean -Setup ...   # needs Hyper-V Administrators

The report goes to target/lab/<time>/: summary.json, the client's scenario reports and a
screenshot of the guest desktop. The exit code is 0 only when every step passed.
#>
[CmdletBinding()]
param(
    [string]$Setup,
    [string]$Checkpoint,
    # Without the steps of the real Rustylight player.
    [switch]$SkipViewer,
    # Show the player's window during its steps instead of keeping it hidden.
    [switch]$VisibleViewer,
    # Leave the firewall rule earlier snapshots carry for the installed service. For a Setup
    # older than 1.9, which adds no rule of its own: without the lab's rule nothing reaches it.
    [switch]$KeepLabFirewallRule,
    [string]$Output = (Join-Path $PSScriptRoot "../../target/lab/$(Get-Date -Format 'yyyyMMdd-HHmmss')")
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
Update-LabClient
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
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

if ($Checkpoint) {
    Invoke-Step "restore checkpoint $Checkpoint" { Restore-LabCheckpoint -Name $Checkpoint }
}
Invoke-Step 'guest desktop' { Wait-LabGuest -Desktop -TimeoutSeconds 300; Install-LabTools; 'rslab desktop up' }

if ($Setup) {
    if (-not $KeepLabFirewallRule) {
        # Snapshots made before Setup added a firewall rule carry one of the lab's own. With it
        # gone, the scenarios below reach the host only through the rule Setup adds.
        Invoke-Step 'no firewall rule but the one Setup adds' {
            Invoke-LabGuest @'
# Every rule that names the installed executable: the lab's own, and narrow ones of earlier
# lab setups. Setup leaves the rules an owner made as the only ones, so any of them left
# here would keep it from adding its own.
$rules = @(Get-NetFirewallApplicationFilter | Where-Object { $_.Program -eq 'C:\Program Files\Rustyshine\rustyshine.exe' } | Get-NetFirewallRule)
$rules | Remove-NetFirewallRule
"rules of earlier lab snapshots removed: $($rules.Count)"
'@
        }
    }
    Invoke-Step 'Setup install in the lab session' {
        $build = (Resolve-Path -LiteralPath $Setup).Path
        Copy-ToLabGuest -Path $build -Destination 'C:\lab\builds\current'
        $run = Invoke-LabSession "& 'C:\lab\builds\current\$(Split-Path -Leaf $build)' setup install 2>&1 | Where-Object { `$_ -is [string] -or `$_.Exception }; exit `$LASTEXITCODE" -TimeoutSeconds 900 -PassThruExitCode
        if ($run.ExitCode -ne 0) { throw "setup install exited with $($run.ExitCode)`n$($run.Output -join "`n")" }
        $run.Output | Where-Object { $_ -match 'установлен|Квитанция|installed|Receipt' }
    }
}

Invoke-Step 'installed build and drivers' {
    Invoke-LabGuest @'
# An installation that was refused or rolled back leaves a receipt too: it names the build
# that did not get installed.
$receipt = Get-ChildItem 'C:\Program Files\Rustyshine' -Filter 'release-*.json' | Sort-Object LastWriteTime |
    ForEach-Object { Get-Content -LiteralPath $_.FullName -Raw | ConvertFrom-Json } |
    Where-Object { $_.status -eq 'installed' } | Select-Object -Last 1
if (-not $receipt) { throw 'No receipt of a finished installation' }
"version $($receipt.version), vgamepad $($receipt.vgamepad) $($receipt.vgamepad_version), vdisplay $($receipt.vdisplay)"
if ($receipt.vgamepad_error) { throw "vgamepad_error: $($receipt.vgamepad_error)" }
$device = Get-PnpDevice -PresentOnly | Where-Object { $_.HardwareID -contains 'Root\RustyshineGamepad' }
if (-not $device -or $device.Status -ne 'OK') { throw 'Rustyshine Virtual Gamepads is not working' }
# A service gets no "allow access?" question from Windows: Setup adds the rule itself, unless
# the owner has rules of their own for the program.
if ($receipt.firewall_error) { throw "firewall_error: $($receipt.firewall_error)" }
if ($receipt.firewall -in 'added', 'kept') {
    $rule = Get-NetFirewallRule -DisplayName 'Rustyshine' -ErrorAction SilentlyContinue
    if (-not $rule) { throw "The receipt says the firewall rule was $($receipt.firewall), and there is none" }
    $program = ($rule | Get-NetFirewallApplicationFilter).Program
    if ($program -ne 'C:\Program Files\Rustyshine\rustyshine.exe') { throw "The firewall rule names $program" }
    if ($receipt.firewall -eq 'added' -and ("$($rule.Enabled)" -ne 'True' -or "$($rule.Direction)" -ne 'Inbound' -or "$($rule.Action)" -ne 'Allow')) {
        throw "The firewall rule Setup added is $($rule.Enabled), $($rule.Direction), $($rule.Action)"
    }
    "firewall rule $($receipt.firewall): $($rule.Direction) $($rule.Action), profiles $($rule.Profile)"
} elseif ($receipt.firewall) {
    "firewall: $($receipt.firewall)"
}
'@
}

# Copied once: the guest may still hold pad.exe from the previous check a moment after it ends,
# and a second copy over it then fails.
Copy-ToLabGuest -Path (Join-Path $PSScriptRoot '../../target/vgamepad/release/pad.exe') -Destination 'C:\lab\tools'
foreach ($check in 'xbox', 'ds4', 'dualsense') {
    Invoke-Step "driver check $check on the desktop" {
        $run = Invoke-LabSession "& 'C:\lab\tools\pad.exe' $check" -TimeoutSeconds 180 -PassThruExitCode
        if ($run.ExitCode -ne 0) { throw ($run.Output -join "`n") }
        $run.Output | Where-Object { $_ -match '^info' }
    }
}

$saved = Join-Path $env:LOCALAPPDATA 'RustyshineLab\labclient.json'
Invoke-Step 'labclient paired' {
    # A reset or a fresh install forgets the pairing; pair again only then.
    $known = (Test-Path -LiteralPath $saved) -and (Test-LabClientPaired)
    if ($known) { 'the host knows the saved identity' } else { Register-LabClient }
}

foreach ($kind in 'xbox', 'ds4', 'dualsense') {
    Invoke-Step "end-to-end $kind over the stream" {
        $report = Join-Path $out "scenario-$kind.json"
        $run = Invoke-LabScenario -Kind $kind -Report $report
        if (-not $run.Passed) { throw "client:`n$($run.Client -join "`n")`nprobe:`n$($run.Probe -join "`n")" }
        $run.Client | Where-Object { $_ -match '^(ok|info)' }
    }
}

Invoke-Step 'end-to-end keyboard and mouse over the stream' {
    $run = Invoke-LabInputScenario -Report (Join-Path $out 'scenario-input.json')
    $run.Seen | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $out 'input-probe.json') -Encoding utf8
    $failed = @($run.Checks.Keys | Where-Object { -not $run.Checks[$_] })
    if (-not $run.Passed) { throw "failed: $($failed -join ', ')`nclient:`n$($run.Client -join "`n")" }
    $run.Checks.Keys | ForEach-Object { "ok   $_" }
}

foreach ($codec in 'h264', 'hevc') {
    Invoke-Step "end-to-end picture over the stream, $codec" {
        $run = Invoke-LabFrameScenario -Output $out -Codec $codec
        if (-not $run.Passed) { throw "$($run.Check -join "`n")`nclient:`n$($run.Client -join "`n")" }
        # The recording has served its purpose; frame-check.json and the PNGs stay.
        Remove-Item -LiteralPath "$($run.Report).video" -ErrorAction SilentlyContinue
        $run.Check | Where-Object { $_ -match '^(ok|info)' }
    }
}

if (-not $SkipViewer) {
    $script:viewerReady = $false
    Invoke-Step 'Rustylight player paired' {
        $viewer = Get-LabViewer
        $version = (& $viewer --version | Out-String).Trim()
        $state = if (Test-LabViewerPaired) { 'the host knows its pairing' } else { Register-LabViewer }
        $script:viewerReady = $true
        "$version, $viewer"
        $state
    }
    if ($script:viewerReady) {
        Invoke-Step 'Rustylight player: keyboard and mouse' {
            $run = Invoke-LabViewerInputScenario -Directory (Join-Path $out 'viewer-input') -Visible:$VisibleViewer
            $run.Seen | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $out 'viewer-input/input-probe.json') -Encoding utf8
            $failed = @($run.Checks.Keys | Where-Object { -not $run.Checks[$_] })
            if (-not $run.Passed) { throw "failed: $($failed -join ', ')`nplayer:`n$($run.Client -join "`n")" }
            $run.Checks.Keys | ForEach-Object { "ok   $_" }
            Format-LabViewerSession $run.Session
        }
        Invoke-Step 'Rustylight player: stream menu' {
            $run = Invoke-LabViewerMenuScenario -Directory (Join-Path $out 'viewer-menu') -Visible:$VisibleViewer
            $run.Seen | ConvertTo-Json -Compress | Set-Content -LiteralPath (Join-Path $out 'viewer-menu/input-probe.json') -Encoding utf8
            $failed = @($run.Checks.Keys | Where-Object { -not $run.Checks[$_] })
            if (-not $run.Passed) { throw "failed: $($failed -join ', ')`nseen: $($run.Seen | ConvertTo-Json -Compress)`nplayer:`n$($run.Client -join "`n")" }
            $run.Checks.Keys | ForEach-Object { "ok   $_" }
        }
        foreach ($codec in 'h264', 'hevc') {
            Invoke-Step "Rustylight player: picture, $codec" {
                $run = Invoke-LabViewerFrameScenario -Output $out -Codec $codec -Visible:$VisibleViewer
                if (-not $run.Passed) {
                    throw "$($run.Check -join "`n")`n$(Format-LabViewerSession $run.Session)`nplayer:`n$($run.Client -join "`n")"
                }
                Remove-Item -LiteralPath "$($run.Report).video" -ErrorAction SilentlyContinue
                $run.Check | Where-Object { $_ -match '^(ok|info)' }
                Format-LabViewerSession $run.Session
            }
        }
    }
}

Invoke-Step 'stream start times' {
    # How long each stream of this run took from the launch request to its first frame, as the
    # host logged it. A host before 1.9 logs none.
    $lines = Invoke-LabGuest @'
Get-ChildItem 'C:\ProgramData\Rustyshine\service-logs\network' -Filter 'network-*.log*' -ErrorAction SilentlyContinue |
    Select-String -Pattern 'Stream start:' | ForEach-Object { $_.Line -replace '^.*Stream start: ', '' }
'@
    $starts = @($lines | Where-Object { $_ -match 'total_ms=(\d+)' } | ForEach-Object {
        [pscustomobject]@{
            Total = [int]$Matches[1]
            Negotiation = if ($_ -match 'negotiation_ms=(\d+)') { [int]$Matches[1] }
            Capture = if ($_ -match 'capture_ms=(\d+)') { [int]$Matches[1] }
            FirstFrame = if ($_ -match 'first_frame_ms=(\d+)') { [int]$Matches[1] }
        }
    })
    if (-not $starts) { return 'the host logged no stream start (a build before 1.9)' }
    $median = { param($values) $sorted = @($values | Sort-Object); $sorted[[int][math]::Floor(($sorted.Count - 1) / 2)] }
    "streams $($starts.Count): to the first frame median $(& $median $starts.Total) ms, max $(($starts.Total | Measure-Object -Maximum).Maximum) ms" +
        " (negotiation $(& $median ($starts.Negotiation | Where-Object { $null -ne $_ })) ms, screen and capture $(& $median $starts.Capture) ms, first frame $(& $median $starts.FirstFrame) ms)"
}

Invoke-Step 'screenshot' { Save-LabScreenshot -Path (Join-Path $out 'desktop.png'); 'desktop.png' }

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
