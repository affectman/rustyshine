# Drive the Rustyshine lab guest from the host: run PowerShell in it over SSH, copy files,
# run commands on its desktop and manage its checkpoints.
#
#   Import-Module ./scripts/lab/LabHost.psm1
#   Install-LabTools
#   Invoke-LabSession 'whoami; [Environment]::UserInteractive'
#
# SSH uses %LOCALAPPDATA%\RustyshineLab\ssh\config, host alias rustyshine-lab, as set up in
# scripts/lab/README.md. Checkpoints need membership in Hyper-V Administrators.

$script:SshConfig = Join-Path $env:LOCALAPPDATA 'RustyshineLab\ssh\config'
$script:Guest = 'rustyshine-lab'
$script:VmName = 'Rustyshine-Win11-Lab'
$script:Tools = 'C:\lab\tools'

function ConvertTo-Base64([string]$Text) {
    [Convert]::ToBase64String([Text.Encoding]::UTF8.GetBytes($Text))
}

# The text as gzip in Base64.
function Compress-Text([string]$Text) {
    $packed = [IO.MemoryStream]::new()
    $gzip = [IO.Compression.GZipStream]::new($packed, [IO.Compression.CompressionLevel]::Optimal)
    $bytes = [Text.Encoding]::UTF8.GetBytes($Text)
    $gzip.Write($bytes, 0, $bytes.Length)
    $gzip.Dispose()
    [Convert]::ToBase64String($packed.ToArray())
}

<#
.SYNOPSIS
Run a PowerShell script in the guest as its SSH administrator and return its output.
Throws when the script exits with a non-zero code, unless -PassThruExitCode is set.
#>
function Invoke-LabGuest {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory, Position = 0)][string]$Script,
        [int]$ConnectTimeout = 8,
        [switch]$PassThruExitCode
    )
    # The script travels as Base64 and is decoded in the guest, so no quoting survives the trip.
    $wrapped = "`$s = [Text.Encoding]::UTF8.GetString([Convert]::FromBase64String('$(ConvertTo-Base64 $Script)'))" +
        "; try { & ([scriptblock]::Create(`$s)); exit `$LASTEXITCODE } catch { `$_; exit 1 }"
    $encoded = [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes($wrapped))
    $output = & ssh -F $script:SshConfig -o "ConnectTimeout=$ConnectTimeout" $script:Guest `
        "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand $encoded" 2>&1
    $code = $LASTEXITCODE
    if ($PassThruExitCode) { return [pscustomobject]@{ Output = $output; ExitCode = $code } }
    if ($code -ne 0) { throw "Guest script exited with $code`n$($output -join "`n")" }
    $output
}

<#
.SYNOPSIS
Copy local files into a guest directory.
#>
function Copy-ToLabGuest {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string[]]$Path,
        [Parameter(Mandatory)][string]$Destination
    )
    Invoke-LabGuest "New-Item -ItemType Directory -Force -Path '$Destination' | Out-Null"
    $target = $Destination.Replace('\', '/')
    & scp -F $script:SshConfig -q @Path "$($script:Guest):$target/"
    if ($LASTEXITCODE -ne 0) { throw "scp exited with $LASTEXITCODE" }
}

<#
.SYNOPSIS
Copy the guest half of the lab, scripts/lab/*.ps1, to C:\lab\tools in the guest.
#>
function Install-LabTools {
    $guestScripts = Get-ChildItem -LiteralPath $PSScriptRoot -Filter '*.ps1' | ForEach-Object FullName
    Copy-ToLabGuest -Path $guestScripts -Destination $script:Tools
}

<#
.SYNOPSIS
Run PowerShell on the lab user's desktop, elevated unless -Limited, and return its output.
#>
function Invoke-LabSession {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory, Position = 0)][string]$Command,
        [int]$TimeoutSeconds = 600,
        [switch]$Limited,
        [switch]$Visible,
        [switch]$PassThruExitCode
    )
    $flags = @(
        if ($Limited) { '-Limited' }
        if ($Visible) { '-Visible' }
    ) -join ' '
    # Compressed: the guest's cmd takes 8191 characters, and three encodings make seven of one.
    $script = "`$m = [IO.MemoryStream]::new([Convert]::FromBase64String('$(Compress-Text $Command)'))" +
        "; `$c = [IO.StreamReader]::new([IO.Compression.GZipStream]::new(`$m, [IO.Compression.CompressionMode]::Decompress)).ReadToEnd()" +
        "; & '$($script:Tools)\Invoke-InSession.ps1' -Command `$c -TimeoutSeconds $TimeoutSeconds $flags; exit `$LASTEXITCODE"
    Invoke-LabGuest $script -PassThruExitCode:$PassThruExitCode
}

<#
.SYNOPSIS
Wait until the guest answers SSH and, with -Desktop, until the lab user's desktop is up.
#>
function Wait-LabGuest {
    [CmdletBinding()]
    param(
        [int]$TimeoutSeconds = 300,
        [switch]$Desktop,
        [string]$User = 'rslab'
    )
    Assert-LabRoute ((Get-LabAddress) -replace ':\d+$')
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    $probe = if ($Desktop) {
        "if (Get-CimInstance Win32_Process -Filter `"Name = 'explorer.exe'`" | Where-Object { (Invoke-CimMethod -InputObject `$_ -MethodName GetOwner).User -eq '$User' }) { exit 0 } else { exit 3 }"
    } else { 'exit 0' }
    while ((Get-Date) -lt $deadline) {
        $result = Invoke-LabGuest $probe -ConnectTimeout 5 -PassThruExitCode
        if ($result.ExitCode -eq 0) { return }
        Start-Sleep -Seconds 3
    }
    throw "The guest was not ready in $TimeoutSeconds s."
}

<#
.SYNOPSIS
Restart the guest and wait for the lab user's desktop.
#>
function Restart-LabGuest {
    [CmdletBinding()]
    param([int]$TimeoutSeconds = 600)
    Invoke-LabGuest 'shutdown.exe /r /t 0 /d p:4:1' -PassThruExitCode | Out-Null
    Start-Sleep -Seconds 15
    Wait-LabGuest -Desktop -TimeoutSeconds $TimeoutSeconds
}

<#
.SYNOPSIS
Save a screenshot of the lab user's desktop to a host file.
#>
function Save-LabScreenshot {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Path)
    $guestFile = "C:\lab\screens\$([guid]::NewGuid().ToString('N')).png"
    Invoke-LabSession @"
New-Item -ItemType Directory -Force -Path C:\lab\screens | Out-Null
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
`$bounds = [Windows.Forms.SystemInformation]::VirtualScreen
`$bitmap = [Drawing.Bitmap]::new(`$bounds.Width, `$bounds.Height)
`$graphics = [Drawing.Graphics]::FromImage(`$bitmap)
`$graphics.CopyFromScreen(`$bounds.Location, [Drawing.Point]::Empty, `$bounds.Size)
`$bitmap.Save('$guestFile', [Drawing.Imaging.ImageFormat]::Png)
"@ | Out-Null
    & scp -F $script:SshConfig -q "$($script:Guest):$($guestFile.Replace('\', '/'))" $Path
    if ($LASTEXITCODE -ne 0) { throw "scp exited with $LASTEXITCODE" }
    Invoke-LabGuest "Remove-Item -LiteralPath '$guestFile'" | Out-Null
}

# The synthetic client: scripts/lab/client (labclient) on this machine, pad.exe probe in the guest.

$script:Repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$script:LabClient = Join-Path $script:Repo 'target/labclient/release/labclient.exe'
$script:Pad = Join-Path $script:Repo 'target/vgamepad/release/pad.exe'

<#
.SYNOPSIS
Build labclient from scripts/lab/client before a run. Cargo does nothing when the build is
current; a run with an older labclient.exe once lacked the `launch` command its scenarios need.
#>
function Update-LabClient {
    $cargo = Get-Command cargo -ErrorAction SilentlyContinue
    $exe = if ($cargo) { $cargo.Source } else { Join-Path $env:USERPROFILE '.cargo/bin/cargo.exe' }
    & $exe build --release --quiet --manifest-path (Join-Path $script:Repo 'scripts/lab/client/Cargo.toml') `
        --target-dir (Join-Path $script:Repo 'target/labclient')
    if ($LASTEXITCODE -ne 0) { throw "labclient build failed with exit code $LASTEXITCODE" }
}
# The real client: Rustylight's desktop player from the checkout next to this one, unless
# RUSTYLIGHT_VIEWER names another build. Its profile (pairing, settings, session reports) stays in
# %LOCALAPPDATA%\RustyshineLab\viewer, apart from the owner's own Rustylight.
$script:ViewerProfile = Join-Path $env:LOCALAPPDATA 'RustyshineLab\viewer'

<#
.SYNOPSIS
The guest's address and the GameStream port, from the SSH configuration.
#>
function Get-LabAddress {
    $line = Select-String -LiteralPath $script:SshConfig -Pattern '^\s*HostName\s+(\S+)' | Select-Object -First 1
    if (-not $line) { throw "No HostName in $script:SshConfig" }
    "$($line.Matches[0].Groups[1].Value):47989"
}

<#
.SYNOPSIS
Type `Pin` into the owner's panel in the guest for the pairing request that waits there,
as the owner would.
#>
function Approve-LabPairing {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Pin, [int]$TimeoutSeconds = 60)
    Invoke-LabSession -TimeoutSeconds ($TimeoutSeconds + 30) @"
`$link = Get-Content -Raw -LiteralPath "`$env:LOCALAPPDATA\Rustyshine\service-panel-url"
if (`$link -notmatch '^http://127\.0\.0\.1:(\d+)/#access=(\S+)') { throw 'Unexpected owner panel link' }
`$base = "http://127.0.0.1:`$(`$Matches[1])"
`$access = @{ 'X-Rustyshine-Access' = `$Matches[2] }
`$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
while ((Get-Date) -lt `$deadline) {
    `$state = Invoke-RestMethod -Uri "`$base/state" -Headers `$access
    if (`$state.pending) {
        `$headers = `$access + @{ 'X-Rustyshine-Token' = `$state.token }
        `$body = @{ id = `$state.pending; pin = '$Pin' } | ConvertTo-Json
        Invoke-RestMethod -Method Post -Uri "`$base/pin" -Headers `$headers -ContentType 'application/json' -Body `$body | Out-Null
        "PIN entered for `$(`$state.pending_label)"
        exit 0
    }
    Start-Sleep -Milliseconds 300
}
throw 'No pairing request reached the panel'
"@
}

<#
.SYNOPSIS
Run a script against the owner's panel in the guest, on the lab user's desktop, where the panel's
access key lives. The script has the panel's $state and posts with Post '/path' @{ ... }. The panel
answers only while that desktop is not locked.
#>
function Invoke-LabPanel {
    [CmdletBinding()]
    param([Parameter(Mandatory, Position = 0)][string]$Body)
    Invoke-LabSession @"
`$link = Get-Content -Raw -LiteralPath "`$env:LOCALAPPDATA\Rustyshine\service-panel-url"
if (`$link -notmatch '^http://127\.0\.0\.1:(\d+)/#access=(\S+)') { throw 'Unexpected owner panel link' }
`$base = "http://127.0.0.1:`$(`$Matches[1])"
`$access = @{ 'X-Rustyshine-Access' = `$Matches[2] }
`$state = Invoke-RestMethod -Uri "`$base/state" -Headers `$access
`$headers = `$access + @{ 'X-Rustyshine-Token' = `$state.token }
function Post(`$path, `$body) {
    Invoke-RestMethod -Method Post -Uri "`$base`$path" -Headers `$headers -ContentType 'application/json' -Body (`$body | ConvertTo-Json -Depth 5) | Out-Null
}
$Body
"@
}

<#
.SYNOPSIS
Put the lab user's session back on the console with its desktop open. SYSTEM attaches a session to
the console without its password; a locked one is taken off first.
#>
function Restore-LabConsole {
    Invoke-LabGuest @'
schtasks.exe /create /tn rs-console /tr 'tscon.exe 1 /dest:console' /sc once /st 00:00 /ru SYSTEM /f | Out-Null
if (Get-Process -Name LogonUI -ErrorAction SilentlyContinue) { tsdiscon.exe 1; Start-Sleep 4 }
if (-not (quser.exe 2>$null | Select-String '\sconsole\s.*Active')) { schtasks.exe /run /tn rs-console | Out-Null; Start-Sleep 5 }
schtasks.exe /delete /tn rs-console /f | Out-Null
'@ -PassThruExitCode | Out-Null
}

<#
.SYNOPSIS
Pair labclient with the host in the guest. The identity stays in
%LOCALAPPDATA%\RustyshineLab\labclient.json for later scenarios.
#>
function Register-LabClient {
    [CmdletBinding()]
    param([string]$Pin = (Get-Random -Minimum 1000 -Maximum 9999).ToString())
    $log = Join-Path ([IO.Path]::GetTempPath()) "labclient-pair-$PID.txt"
    $client = Start-Process -FilePath $script:LabClient -ArgumentList 'pair', (Get-LabAddress), $Pin `
        -NoNewWindow -PassThru -RedirectStandardOutput $log
    try {
        Approve-LabPairing -Pin $Pin
        if (-not $client.WaitForExit(30000)) { throw 'labclient did not finish pairing' }
        Get-Content -LiteralPath $log
        if ($client.ExitCode -ne 0) { throw "labclient pair exited with $($client.ExitCode)" }
    } finally {
        if (-not $client.HasExited) { $client.Kill() }
        Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    }
}

<#
.SYNOPSIS
Take Rustyshine off the guest completely: Setup's uninstall from the lab session, then what it
keeps on purpose (profile and pairings, service logs, the publisher certificate) and any driver
package or device left over, so the next install starts from nothing.
#>
function Clear-LabRustyshine {
    $exe = 'C:\Program Files\Rustyshine\rustyshine.exe'
    if ((Invoke-LabGuest "Test-Path -LiteralPath '$exe'") -eq 'True') {
        $run = Invoke-LabSession "& '$exe' setup uninstall --confirmed 2>&1 | Where-Object { `$_ -is [string] }; exit `$LASTEXITCODE" -TimeoutSeconds 600 -PassThruExitCode
        if ($run.ExitCode -ne 0) { throw "setup uninstall exited with $($run.ExitCode)`n$($run.Output -join "`n")" }
        $run.Output | Where-Object { $_ -match 'удален|Removing' }
    }
    Invoke-LabGuest @'
foreach ($dir in 'C:\Program Files\Rustyshine', 'C:\ProgramData\Rustyshine', 'C:\Users\rslab\AppData\Local\Rustyshine') {
    if (Test-Path -LiteralPath $dir) { Remove-Item -LiteralPath $dir -Recurse -Force; "removed $dir" }
}
foreach ($store in 'Root', 'TrustedPublisher') {
    Get-ChildItem "Cert:\LocalMachine\$store" | Where-Object Subject -eq 'CN=Rustyshine Driver Publisher' |
        ForEach-Object { Remove-Item -LiteralPath $_.PSPath; "removed the publisher certificate from $store" }
}
Get-PnpDevice | Where-Object { $_.HardwareID -contains 'Root\RustyshineGamepad' -or $_.HardwareID -contains 'Root\RustyshineVDisplay' } |
    ForEach-Object { pnputil.exe /remove-device $_.InstanceId | Out-Null; "removed device $($_.InstanceId)" }
Get-WindowsDriver -Online | Where-Object { (Split-Path -Leaf $_.OriginalFileName) -in 'rustyshinevdisplay.inf', 'rustyshinegamepad.inf' } |
    ForEach-Object { pnputil.exe /delete-driver $_.Driver /uninstall /force | Out-Null; "removed driver package $($_.Driver)" }
'@
}

<#
.SYNOPSIS
Whether the host in the guest still knows labclient's saved identity.
#>
function Test-LabClientPaired {
    & $script:LabClient check (Get-LabAddress) | Out-Null
    $LASTEXITCODE -eq 0
}

<#
.SYNOPSIS
Play one controller scenario end to end: labclient streams from the guest and sends the
controller, pad.exe probe reads it where a game would and answers. Returns a summary and
leaves labclient's JSON report in -Report.
#>
function Invoke-LabScenario {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][ValidateSet('xbox', 'ds4', 'dualsense')][string]$Kind,
        [string]$Report = (Join-Path ([IO.Path]::GetTempPath()) "labclient-$Kind.json")
    )
    Copy-ToLabGuest -Path $script:Pad -Destination $script:Tools
    $log = Join-Path ([IO.Path]::GetTempPath()) "labclient-$Kind-$PID.txt"
    $client = Start-Process -FilePath $script:LabClient -ArgumentList 'scenario', (Get-LabAddress), $Kind, $Report `
        -NoNewWindow -PassThru -RedirectStandardOutput $log
    try {
        $probe = Invoke-LabSession "& '$($script:Tools)\pad.exe' probe $Kind" -TimeoutSeconds 150 -PassThruExitCode
        if (-not $client.WaitForExit(60000)) { throw 'labclient did not finish' }
        [pscustomobject]@{
            Scenario = $Kind
            Passed = $client.ExitCode -eq 0 -and $probe.ExitCode -eq 0
            Client = Get-Content -LiteralPath $log
            Probe = $probe.Output
            Report = $Report
        }
    } finally {
        if (-not $client.HasExited) { $client.Kill() }
        Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    }
}

<#
.SYNOPSIS
Open a catalog entry of the host in the guest with labclient, wait for 30 frames of it and quit
it: a stream with no input at all. Of several entries each opens the moment the one before it is
quit. With -Leave the last connection only drops, and the host keeps the session for a minute.
#>
function Invoke-LabLaunch {
    [CmdletBinding()]
    param([string[]]$Title = 'Desktop', [switch]$Leave)
    $log = Join-Path ([IO.Path]::GetTempPath()) "labclient-launch-$PID.txt"
    $arguments = @('launch', (Get-LabAddress)) + $Title + @(if ($Leave) { 'leave' })
    $client = Start-Process -FilePath $script:LabClient -ArgumentList $arguments `
        -NoNewWindow -PassThru -RedirectStandardOutput $log
    try {
        if (-not $client.WaitForExit(90000)) { throw 'labclient did not finish' }
        [pscustomobject]@{
            Scenario = "launch $Title"
            Passed = $client.ExitCode -eq 0
            Client = Get-Content -LiteralPath $log
        }
    } finally {
        if (-not $client.HasExited) { $client.Kill() }
        Remove-Item -LiteralPath $log -ErrorAction SilentlyContinue
    }
}

<#
.SYNOPSIS
Open a probe window on the guest desktop (InputProbe.ps1, FrameProbe.ps1), stream to it with
labclient scenario -Kind and return both sides: the client's output and the probe's record.
#>
function Invoke-LabWindowScenario {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Kind,
        [Parameter(Mandatory)][string]$Probe,
        [Parameter(Mandatory)][string]$Report,
        # Starts another client instead of labclient: gets the log path, returns the process.
        [scriptblock]$StartClient
    )
    $probeDir = 'C:\lab\window-probe'
    Invoke-LabGuest "Remove-Item -LiteralPath '$probeDir' -Recurse -Force -ErrorAction SilentlyContinue" | Out-Null
    $module = Join-Path $PSScriptRoot 'LabHost.psm1'
    $window = Start-ThreadJob -ScriptBlock {
        Import-Module $using:module
        # A game runs with the user's ordinary token. Input into elevated windows needs the
        # owner's approval in the panel, which is a separate scenario.
        Invoke-LabSession "& 'C:\lab\tools\$using:Probe' -Directory '$using:probeDir'" -TimeoutSeconds 150 -PassThruExitCode -Limited
    }
    $log = Join-Path ([IO.Path]::GetTempPath()) "labclient-$Kind-$PID.txt"
    $client = $null
    try {
        $deadline = (Get-Date).AddSeconds(60)
        while ((Invoke-LabGuest "Test-Path -LiteralPath '$probeDir\ready'") -ne 'True') {
            if ((Get-Date) -gt $deadline) { throw "The $Probe window did not come up." }
            Start-Sleep -Seconds 1
        }
        $client = if ($StartClient) {
            & $StartClient $log
        } else {
            Start-Process -FilePath $script:LabClient -ArgumentList 'scenario', (Get-LabAddress), $Kind, $Report `
                -NoNewWindow -PassThru -RedirectStandardOutput $log
        }
        if (-not $client.WaitForExit(90000)) { throw 'the client did not finish' }
        $probeRun = Receive-Job -Job $window -Wait -AutoRemoveJob
        [pscustomobject]@{
            ClientExit = $client.ExitCode
            # CPU time of the whole client process, all threads: what the stream costs the client.
            ClientCpuSeconds = $client.TotalProcessorTime.TotalSeconds
            Client = @(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue) + @(Get-Content -LiteralPath "$log.err" -ErrorAction SilentlyContinue)
            ProbeExit = $probeRun.ExitCode
            Seen = (Invoke-LabGuest "Get-Content -Raw -LiteralPath '$probeDir\result.json'") -join "`n" | ConvertFrom-Json
        }
    } finally {
        if ($client -and -not $client.HasExited) { $client.Kill() }
        Get-Job -Id $window.Id -ErrorAction SilentlyContinue | Remove-Job -Force
        Remove-Item -LiteralPath $log, "$log.err" -ErrorAction SilentlyContinue
    }
}

<#
.SYNOPSIS
Where a point of the client's picture lands on the guest screen: the host fits a screen of
another shape into the picture with bars, as src/platform/windows/placement.rs does.
#>
function Get-LabScreenPoint {
    param([double[]]$Screen, [double[]]$Frame, [double[]]$At)
    $wide = $Screen[0] * $Frame[1]
    $tall = $Screen[1] * $Frame[0]
    $x0 = 0.0; $y0 = 0.0; $w = $Frame[0]; $h = $Frame[1]
    if ([math]::Abs($wide - $tall) * 100 -ge [math]::Max($wide, $tall)) {
        if ($wide -gt $tall) {
            $h = $Frame[0] * $Screen[1] / $Screen[0]; $y0 = ($Frame[1] - $h) / 2
        } else {
            $w = $Frame[1] * $Screen[0] / $Screen[1]; $x0 = ($Frame[0] - $w) / 2
        }
    }
    $along = { param([double]$v, [double]$start, [double]$size, [double]$length) [math]::Min(1.0, [math]::Max(0.0, ($v - $start) / $size)) * ($length - 1) }
    [pscustomobject]@{
        X = & $along $At[0] $x0 $w $Screen[0]
        Y = & $along $At[1] $y0 $h $Screen[1]
    }
}

<#
.SYNOPSIS
Keyboard, mouse and Unicode text end to end: labclient types into InputProbe.ps1's window,
and the probe's record is compared with what was sent.
#>
function Invoke-LabInputScenario {
    [CmdletBinding()]
    param([string]$Report = (Join-Path ([IO.Path]::GetTempPath()) 'labclient-input.json'))
    $run = Invoke-LabWindowScenario -Kind input -Probe InputProbe.ps1 -Report $Report
    $seen = $run.Seen
    $wantKeys = 'A', 'B', 'C', 'D1', 'D2', 'D3', 'Return', 'F12'
    $keys = @($seen.keys | Where-Object { $_ -in $wantKeys })
    $wantText = "abc123`r" + 'Привет 🎮'
    # H was held for 1.2 s. The host repeats a held key after 500 ms, about 30 times a second,
    # and Windows types an h for every press.
    $held = @($seen.keys | Where-Object { $_ -eq 'H' }).Count
    $heldTyped = @($seen.codes | Where-Object { $_ -eq 104 }).Count
    $typed = @($seen.codes | Where-Object { $_ -ne 104 })
    $quarter = Get-LabScreenPoint -Screen $seen.width, $seen.height -Frame 1280, 720 -At 400, 180
    $middle = @($seen.clicks | Where-Object { $_ -like 'Middle@*' }) | Select-Object -First 1
    $landed = if ($middle) { [int[]]($middle -replace '^Middle@', '' -split ',') }
    $checks = [ordered]@{
        'keys in order' = ($keys -join ',') -eq ($wantKeys -join ',')
        'text with Cyrillic and emoji' = ($typed -join ',') -eq (@($wantText.ToCharArray() | ForEach-Object { [int]$_ }) -join ',')
        'a held key repeats until its release' = $held -ge 8 -and $held -le 30 -and $heldTyped -eq $held
        'left click focused the window' = @($seen.clicks)[0] -like 'Left@*'
        'right click' = [bool](@($seen.clicks) | Where-Object { $_ -like 'Right@*' })
        'mouse moved' = $seen.moves -gt 0
        'wheel up and down' = (@($seen.wheel) -contains 120) -and (@($seen.wheel | Where-Object { $_ -lt 0 }).Count -gt 0)
        'click lands through the bars' = $landed -and [math]::Abs($landed[0] - $quarter.X) -le 3 -and [math]::Abs($landed[1] - $quarter.Y) -le 3
        'probe ended by F12' = -not $seen.timeout
    }
    $failed = @($checks.Keys | Where-Object { -not $checks[$_] })
    [pscustomobject]@{
        Scenario = 'input'
        Expected = $quarter
        Passed = $run.ClientExit -eq 0 -and $run.ProbeExit -eq 0 -and $failed.Count -eq 0
        Checks = $checks
        Seen = $seen
        Client = $run.Client
        Report = $Report
    }
}

<#
.SYNOPSIS
The picture end to end: FrameProbe.ps1 shows a known pattern, labclient records the video and
presses Space 40 times, each press flips the probe's centre square. frame_check.py decodes
the recording, checks the pattern and measures each press to the first frame that shows it.
#>
function Invoke-LabFrameScenario {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Output,
        [ValidateSet('h264', 'hevc')][string]$Codec = 'h264'
    )
    $dir = (New-Item -ItemType Directory -Force -Path (Join-Path $Output "frame-$Codec")).FullName
    $report = Join-Path $dir 'scenario-frame.json'
    $kind = if ($Codec -eq 'hevc') { 'frame-hevc' } else { 'frame' }
    $run = Invoke-LabWindowScenario -Kind $kind -Probe FrameProbe.ps1 -Report $report
    $run.Seen | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dir 'probe.json') -Encoding utf8
    $check = & python -B (Join-Path $PSScriptRoot 'frame_check.py') $report $dir 2>&1
    $verdict = $LASTEXITCODE
    [pscustomobject]@{
        Scenario = "frame $Codec"
        Passed = $run.ClientExit -eq 0 -and $run.ProbeExit -eq 0 -and $verdict -eq 0 -and -not $run.Seen.timeout
        Check = $check
        Seen = $run.Seen
        Client = $run.Client
        Report = $report
    }
}

# The VM and its checkpoints. Hyper-V answers only members of Hyper-V Administrators
# (S-1-5-32-578), and only after a sign-in that put the group in the token.

# The guest's GPU partition, kept here while a checkpoint operation has it removed.
$script:GpuRecord = Join-Path $env:LOCALAPPDATA 'RustyshineLab\gpu-partition.txt'

function Get-LabVm { Get-VM -Name $script:VmName -ErrorAction Stop }

<#
.SYNOPSIS
Refuse to talk to the guest when this PC would not reach its address through the VM's switch.

.DESCRIPTION
The Default Switch takes a new subnet at every boot of the PC, and a VPN can claim the same
one. It happened: with a VPN connected, everything the lab sent to its guest left through
the VPN, to whatever has that address there, and the guest only looked slow to start.
Nothing is sent to an address that is not routed through the switch of the VM.
#>
function Assert-LabRoute {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Address)
    $switch = (Get-VMNetworkAdapter -VMName $script:VmName | Select-Object -First 1).SwitchName
    $through = (Find-NetRoute -RemoteIPAddress $Address -ErrorAction Stop | Where-Object InterfaceAlias | Select-Object -First 1).InterfaceAlias
    if ($through -ne "vEthernet ($switch)") {
        throw "This PC reaches the guest's address $Address through '$through', not through the VM's switch 'vEthernet ($switch)': another network, most likely a VPN, claims that subnet. Disconnect it, or add a host route to the guest on the switch's interface, and run the lab again."
    }
}

<#
.SYNOPSIS
Start the guest, follow its address into the SSH configuration and wait for the lab desktop.
The Default Switch hands out a new subnet after a host reboot.
#>
function Start-LabVm {
    [CmdletBinding()]
    param([int]$TimeoutSeconds = 600)
    if ((Get-LabVm).State -ne 'Running') {
        # Checkpoints keep the absolute path of the ISO in the DVD drive. Once that file is moved,
        # Hyper-V refuses to start the guest, and the lab never needs the disc, so it is ejected.
        Get-VMDvdDrive -VMName $script:VmName | Where-Object { $_.Path -and -not (Test-Path -LiteralPath $_.Path) } |
            ForEach-Object { Set-VMDvdDrive -VMName $script:VmName -ControllerNumber $_.ControllerNumber -ControllerLocation $_.ControllerLocation -Path $null -ErrorAction Stop }
        Start-VM -Name $script:VmName -ErrorAction Stop
    }
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    $address = $null
    while (-not $address) {
        if ((Get-Date) -gt $deadline) { throw 'The guest reported no IPv4 address.' }
        Start-Sleep -Seconds 2
        $address = (Get-VMNetworkAdapter -VMName $script:VmName).IPAddresses |
            Where-Object { $_ -match '^\d+\.\d+\.\d+\.\d+$' -and $_ -notlike '169.254.*' } | Select-Object -First 1
    }
    Assert-LabRoute $address
    $config = Get-Content -LiteralPath $script:SshConfig
    $updated = $config -replace '^(\s*HostName\s+)\S+\s*$', "`${1}$address"
    if (($updated -join "`n") -ne ($config -join "`n")) {
        Set-Content -LiteralPath $script:SshConfig -Value $updated
        Write-Verbose "Guest address is now $address"
    }
    Wait-LabGuest -Desktop -TimeoutSeconds ([int]($deadline - (Get-Date)).TotalSeconds)
}

<#
.SYNOPSIS
Shut the guest down cleanly and wait until it is off.
#>
function Stop-LabVm {
    [CmdletBinding()]
    param([switch]$TurnOff)
    if ((Get-LabVm).State -eq 'Off') { return }
    if ($TurnOff) { Stop-VM -Name $script:VmName -TurnOff -Force -ErrorAction Stop }
    else { Stop-VM -Name $script:VmName -Force -ErrorAction Stop }
}

# Hyper-V refuses checkpoints of a VM with a GPU partition, even when it is off. The partition
# comes off for the operation and goes back with the same GPU, whatever the checkpoint holds.
function Invoke-WithoutGpuPartition([scriptblock]$Body) {
    $paths = @((Get-VMGpuPartitionAdapter -VMName $script:VmName).InstancePath | Where-Object { $_ })
    if ($paths) {
        New-Item -ItemType Directory -Force -Path (Split-Path $script:GpuRecord) | Out-Null
        Set-Content -LiteralPath $script:GpuRecord -Value $paths
    } elseif (Test-Path -LiteralPath $script:GpuRecord) {
        # An earlier run was interrupted between removing the partition and adding it back.
        $paths = @(Get-Content -LiteralPath $script:GpuRecord)
    }
    Get-VMGpuPartitionAdapter -VMName $script:VmName | Remove-VMGpuPartitionAdapter -ErrorAction Stop
    try {
        & $Body
    } finally {
        if (-not (Get-VMGpuPartitionAdapter -VMName $script:VmName)) {
            foreach ($path in $paths) { Add-VMGpuPartitionAdapter -VMName $script:VmName -InstancePath $path -ErrorAction Stop }
        }
    }
}

<#
.SYNOPSIS
Save the guest as checkpoint `Name`, replacing one of that name. The guest is shut down for it
and started again if it was running.
#>
function Save-LabCheckpoint {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Name)
    $wasRunning = (Get-LabVm).State -eq 'Running'
    Stop-LabVm
    Invoke-WithoutGpuPartition {
        Get-VMSnapshot -VMName $script:VmName -Name $Name -ErrorAction SilentlyContinue | Remove-VMSnapshot -Confirm:$false
        Checkpoint-VM -Name $script:VmName -SnapshotName $Name -ErrorAction Stop
    }
    if ($wasRunning) { Start-LabVm }
}

<#
.SYNOPSIS
Return the guest to a checkpoint, start it and wait for the lab user's desktop.
#>
function Restore-LabCheckpoint {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Name,
        [int]$TimeoutSeconds = 600
    )
    $checkpoint = Get-VMSnapshot -VMName $script:VmName -Name $Name -ErrorAction Stop
    Stop-LabVm -TurnOff
    Invoke-WithoutGpuPartition { Restore-VMSnapshot -VMSnapshot $checkpoint -Confirm:$false -ErrorAction Stop }
    Start-LabVm -TimeoutSeconds $TimeoutSeconds
}

<#
.SYNOPSIS
The Rustylight player the lab streams with: RUSTYLIGHT_VIEWER, or the release build of the
checkout next to this one (cargo build --release -p rustylight there).
#>
function Get-LabViewer {
    $viewer = if ($env:RUSTYLIGHT_VIEWER) { $env:RUSTYLIGHT_VIEWER } else {
        Join-Path (Split-Path -Parent $script:Repo) 'rustylight/target/release/rustylight.exe'
    }
    if (-not (Test-Path -LiteralPath $viewer)) {
        throw "No Rustylight player at $viewer. Build it: cargo build --release -p rustylight in the Rustylight checkout, or set RUSTYLIGHT_VIEWER."
    }
    (Resolve-Path -LiteralPath $viewer).Path
}

<#
.SYNOPSIS
Start the Rustylight player with the lab's profile. Output goes to -Log and -Log.err.
#>
function Start-LabViewer {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string[]]$Arguments, [hashtable]$Environment = @{}, [Parameter(Mandatory)][string]$Log)
    New-Item -ItemType Directory -Force -Path $script:ViewerProfile | Out-Null
    $variables = @{ RUSTYLIGHT_PROFILE_DIR = $script:ViewerProfile } + $Environment
    $process = Start-Process -FilePath (Get-LabViewer) -ArgumentList $Arguments -Environment $variables -NoNewWindow -PassThru `
        -RedirectStandardOutput $Log -RedirectStandardError "$Log.err"
    # Without an open handle .NET loses the exit code of a process that ends before it is asked.
    $null = $process.Handle
    $process
}

<#
.SYNOPSIS
Run the Rustylight player to its end and return its exit code and output.
#>
function Invoke-LabViewer {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string[]]$Arguments, [int]$TimeoutSeconds = 60)
    $log = Join-Path ([IO.Path]::GetTempPath()) "rustylight-lab-$PID-$(Get-Random).txt"
    $viewer = Start-LabViewer -Arguments $Arguments -Log $log
    try {
        if (-not $viewer.WaitForExit($TimeoutSeconds * 1000)) { throw "rustylight $($Arguments[0]) did not finish in $TimeoutSeconds s" }
        [pscustomobject]@{
            ExitCode = $viewer.ExitCode
            Output = @(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue) + @(Get-Content -LiteralPath "$log.err" -ErrorAction SilentlyContinue)
        }
    } finally {
        if (-not $viewer.HasExited) { $viewer.Kill() }
        Remove-Item -LiteralPath $log, "$log.err" -ErrorAction SilentlyContinue
    }
}

<#
.SYNOPSIS
Pair the Rustylight player with the host in the guest, the way a user does: rustylight pair
shows a PIN, the lab types it into the owner's panel.
#>
function Register-LabViewer {
    [CmdletBinding()]
    param([string]$Pin = (Get-Random -Minimum 1000 -Maximum 9999).ToString())
    # From a fresh identity: after a checkpoint or a reinstall the host has a new certificate,
    # and the old profile would refuse it as a changed computer instead of pairing again.
    Remove-Item -LiteralPath (Join-Path $script:ViewerProfile 'profile.dpapi') -ErrorAction SilentlyContinue
    $log = Join-Path ([IO.Path]::GetTempPath()) "rustylight-pair-$PID.txt"
    $viewer = Start-LabViewer -Arguments 'pair', (Get-LabAddress), '--pin', $Pin -Log $log
    try {
        Approve-LabPairing -Pin $Pin
        if (-not $viewer.WaitForExit(30000)) { throw 'rustylight pair did not finish' }
        $output = @(Get-Content -LiteralPath $log -ErrorAction SilentlyContinue) + @(Get-Content -LiteralPath "$log.err" -ErrorAction SilentlyContinue)
        if ($viewer.ExitCode -ne 0) { throw "rustylight pair exited with $($viewer.ExitCode)`n$($output -join "`n")" }
        $output
    } finally {
        if (-not $viewer.HasExited) { $viewer.Kill() }
        Remove-Item -LiteralPath $log, "$log.err" -ErrorAction SilentlyContinue
    }
}

<#
.SYNOPSIS
Whether the host in the guest still knows the player's pairing: its app list needs it.
#>
function Test-LabViewerPaired {
    if (-not (Test-Path -LiteralPath (Join-Path $script:ViewerProfile 'profile.dpapi'))) { return $false }
    (Invoke-LabViewer -Arguments 'list', (Get-LabAddress)).ExitCode -eq 0
}

<#
.SYNOPSIS
Stream the guest's Desktop with the Rustylight player while a probe window is open, a scripted
user at the keys (RUSTYLIGHT_TEST_INPUT). The player's window stays hidden unless -Visible; the
session report (JSONL) and the per-second stats are copied to -Directory.
#>
function Invoke-LabViewerWindowScenario {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Probe,
        [Parameter(Mandatory)][string]$Directory,
        [Parameter(Mandatory)][string[]]$Script,
        [ValidateSet('h264', 'hevc')][string]$Codec = 'h264',
        [switch]$Record,
        [switch]$Visible
    )
    $dir = (New-Item -ItemType Directory -Force -Path $Directory).FullName
    $scriptFile = Join-Path $dir 'input-script.txt'
    $Script | Set-Content -LiteralPath $scriptFile -Encoding utf8
    $report = Join-Path $dir 'viewer-record.json'
    $stats = Join-Path $dir 'viewer-stats.txt'
    $logs = Join-Path $script:ViewerProfile 'logs'
    $since = Get-Date
    $environment = @{
        RUSTYLIGHT_STREAM_SECONDS = '90'
        RUSTYLIGHT_TEST_INPUT = $scriptFile
        RUSTYLIGHT_RECORD_METRICS = '1'
        RUSTYLIGHT_STATS = $stats
    }
    if ($Record) { $environment.RUSTYLIGHT_TEST_RECORD = $report }
    if (-not $Visible) { $environment.RUSTYLIGHT_TEST_HIDDEN = '1' }
    $arguments = 'stream', (Get-LabAddress), 'Desktop', '--width', '1280', '--height', '720', '--fps', '60',
        '--bitrate', '8000', '--codec', $Codec, '--window-mode', 'windowed'
    # Runs inside Invoke-LabWindowScenario, which sees this function's variables.
    $start = { param($log) Start-LabViewer -Arguments $arguments -Environment $environment -Log $log }
    $run = Invoke-LabWindowScenario -Kind viewer -Probe $Probe -Report $report -StartClient $start
    $session = Get-ChildItem -LiteralPath $logs -Filter '*.jsonl' -ErrorAction SilentlyContinue |
        Where-Object LastWriteTime -ge $since | Sort-Object LastWriteTime | Select-Object -Last 1
    $summary = $null
    if ($session) {
        Copy-Item -LiteralPath $session.FullName -Destination (Join-Path $dir 'viewer-session.jsonl')
        $summary = Get-Content -LiteralPath $session.FullName | ForEach-Object { $_ | ConvertFrom-Json } |
            Where-Object type -eq 'summary' | Select-Object -Last 1
    }
    if ($summary -and $summary.elapsed_s -gt 0) {
        $summary | Add-Member -NotePropertyName client_cpu_percent -NotePropertyValue (100 * $run.ClientCpuSeconds / $summary.elapsed_s)
    }
    $run | Add-Member -NotePropertyName Report -NotePropertyValue $report
    $run | Add-Member -NotePropertyName Session -NotePropertyValue $summary
    $run
}

<#
.SYNOPSIS
The player's numbers from its session report, one line for the lab's summary.
#>
function Format-LabViewerSession {
    param($Summary)
    if (-not $Summary) { return 'no session report' }
    $value = { param($v, $format) if ($null -eq $v) { 'n/a' } else { $format -f $v } }
    'received {0} fps, presented {1} fps, decode+submit {2} ms, decoder queue {3} ms, input->frame {4} ms, lost {5} of {6} packets, FEC repairs {7}, audio buffer {8} ms, player CPU {9} % of a core' -f `
        (& $value $Summary.video_received_fps '{0:N1}'),
        (& $value $Summary.video_present_submissions_fps '{0:N1}'),
        (& $value $Summary.decode_and_submit_avg_ms '{0:N2}'),
        (& $value $Summary.video_decode_queue_avg_ms '{0:N2}'),
        (& $value $Summary.interval_input_to_frame_avg_ms '{0:N1}'),
        $Summary.video_packets_lost, $Summary.video_packets_expected, $Summary.video_fec_repaired,
        (& $value $Summary.audio_buffer_ms '{0:N0}'),
        (& $value $Summary.client_cpu_percent '{0:N1}')
}

<#
.SYNOPSIS
Keyboard and mouse through the real player: a scripted user presses keys and moves, clicks and
scrolls the mouse in the player's window; they go through its keyboard map and pointer modes to
the host, and InputProbe.ps1 records what reached the guest desktop. Unicode text has no key on
the keyboard and stays with labclient's scenario.
#>
function Invoke-LabViewerInputScenario {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Directory, [switch]$Visible)
    $script = @(
        'frames 30', 'pointer desktop', 'click left 640 360', 'wait 300',
        'key A', 'key B', 'key C', 'key 1', 'key 2', 'key 3', 'key Return', 'wait 200',
        'move 700 400', 'move 720 420', 'click right 720 420', 'wait 200', 'key Escape',
        # Apart: within one pass the player adds the two notches up to nothing, as it should.
        'wheel 1', 'wait 100', 'wheel -1', 'wait 100', 'click middle 400 180', 'wait 300', 'key F12', 'wait 1000', 'end'
    )
    $run = Invoke-LabViewerWindowScenario -Probe InputProbe.ps1 -Directory $Directory -Script $script -Visible:$Visible
    $seen = $run.Seen
    $wantKeys = 'A', 'B', 'C', 'D1', 'D2', 'D3', 'Return', 'F12'
    $keys = @($seen.keys | Where-Object { $_ -in $wantKeys })
    $wantText = "abc123`r"
    $quarter = Get-LabScreenPoint -Screen $seen.width, $seen.height -Frame 1280, 720 -At 400, 180
    $middle = @($seen.clicks | Where-Object { $_ -like 'Middle@*' }) | Select-Object -First 1
    $landed = if ($middle) { [int[]]($middle -replace '^Middle@', '' -split ',') }
    $checks = [ordered]@{
        'keys in order' = ($keys -join ',') -eq ($wantKeys -join ',')
        'typed text, no stuck modifier' = (@($seen.codes | Select-Object -First $wantText.Length) -join ',') -eq (@($wantText.ToCharArray() | ForEach-Object { [int]$_ }) -join ',')
        'left click focused the window' = @($seen.clicks)[0] -like 'Left@*'
        'right click' = [bool](@($seen.clicks) | Where-Object { $_ -like 'Right@*' })
        'mouse moved' = $seen.moves -gt 0
        'wheel up and down' = (@($seen.wheel) -contains 120) -and (@($seen.wheel | Where-Object { $_ -lt 0 }).Count -gt 0)
        'click lands through the bars' = $landed -and [math]::Abs($landed[0] - $quarter.X) -le 3 -and [math]::Abs($landed[1] - $quarter.Y) -le 3
        'probe ended by F12' = -not $seen.timeout
        'session report written' = $null -ne $run.Session
    }
    $failed = @($checks.Keys | Where-Object { -not $checks[$_] })
    [pscustomobject]@{
        Scenario = 'viewer input'
        Expected = $quarter
        Passed = $run.ClientExit -eq 0 -and $run.ProbeExit -eq 0 -and $failed.Count -eq 0
        Checks = $checks
        Seen = $seen
        Client = $run.Client
        Session = $run.Session
    }
}

<#
.SYNOPSIS
The player's stream menu (Rustylight 1.9): opened with Ctrl+Shift+Alt+O, it takes the keys and
nothing of them reaches the host; Escape closes it and typing reaches the host again without a
modifier left held; "Disconnect" in the menu ends the session long before the run's limit.
#>
function Invoke-LabViewerMenuScenario {
    [CmdletBinding()]
    param([Parameter(Mandatory)][string]$Directory, [switch]$Visible)
    $menu = 'down Left Ctrl', 'down Left Shift', 'down Left Alt', 'key O', 'up Left Alt', 'up Left Shift', 'up Left Ctrl', 'wait 300'
    $script = @(
        'frames 30', 'pointer desktop', 'click left 640 360', 'wait 300', 'key A', 'wait 200'
    ) + $menu + @(
        # Inside the menu: none of these reaches the host. Escape closes it.
        'key B', 'key Down', 'key Up', 'key Return', 'wait 200'
    ) + $menu + @(
        'key Escape', 'wait 300', 'key C', 'wait 200', 'key F12', 'wait 1000'
    ) + $menu + @(
        # From "Continue", up three entries: "Disconnect" (above "End the game" and "Close").
        'key Up', 'key Up', 'key Up', 'key Return', 'wait 60000', 'end'
    )
    $run = Invoke-LabViewerWindowScenario -Probe InputProbe.ps1 -Directory $Directory -Script $script -Visible:$Visible
    $seen = $run.Seen
    $watched = 'A', 'B', 'C', 'Up', 'Down', 'Return', 'Escape', 'F12'
    $keys = @($seen.keys | Where-Object { $_ -in $watched })
    $checks = [ordered]@{
        'only the keys outside the menu' = ($keys -join ',') -eq 'A,C,F12'
        'typed a and c, no modifier left held' = (@($seen.codes) -join ',') -eq '97,99'
        'probe ended by F12' = -not $seen.timeout
        'Disconnect in the menu ended the session' = $run.Session -and $run.Session.elapsed_s -lt 45
    }
    $failed = @($checks.Keys | Where-Object { -not $checks[$_] })
    [pscustomobject]@{
        Scenario = 'viewer menu'
        Passed = $run.ClientExit -eq 0 -and $run.ProbeExit -eq 0 -and $failed.Count -eq 0
        Checks = $checks
        Seen = $seen
        Client = $run.Client
        Session = $run.Session
    }
}

<#
.SYNOPSIS
The picture through the real player: FrameProbe.ps1's pattern, 40 Space presses by the scripted
user, the access units recorded as they reach the player's decoder. frame_check.py measures each
press to the first frame that shows it, as for labclient; the session report adds what labclient
cannot see: decoding, presentation, audio and the host's latency probe.
#>
function Invoke-LabViewerFrameScenario {
    [CmdletBinding()]
    param(
        [Parameter(Mandatory)][string]$Output,
        [ValidateSet('h264', 'hevc')][string]$Codec = 'h264',
        [int]$Presses = 40,
        [switch]$Visible
    )
    $dir = (New-Item -ItemType Directory -Force -Path (Join-Path $Output "viewer-frame-$Codec")).FullName
    $script = @('frames 30', 'pointer desktop', 'click left 640 360', 'wait 800') +
        @(1..$Presses | ForEach-Object { 'mark'; 'key Space'; 'wait 400' }) +
        @('key F12', 'wait 500', 'end')
    $run = Invoke-LabViewerWindowScenario -Probe FrameProbe.ps1 -Directory $dir -Script $script -Codec $Codec -Record -Visible:$Visible
    $run.Seen | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $dir 'probe.json') -Encoding utf8
    $check = if (Test-Path -LiteralPath $run.Report) {
        & python -B (Join-Path $PSScriptRoot 'frame_check.py') $run.Report $dir 2>&1
    } else { 'FAIL the player wrote no recording' }
    $verdict = if (Test-Path -LiteralPath $run.Report) { $LASTEXITCODE } else { 1 }
    $s = $run.Session
    # The player must keep up with what arrives: every frame decoded and handed to the screen.
    $kept = $s -and $s.video_received -gt 0 -and $s.video_present_submissions -ge 0.95 * $s.video_received
    [pscustomobject]@{
        Scenario = "viewer frame $Codec"
        Passed = $run.ClientExit -eq 0 -and $run.ProbeExit -eq 0 -and $verdict -eq 0 -and -not $run.Seen.timeout -and $kept
        Check = $check
        Session = $s
        Seen = $run.Seen
        Client = $run.Client
        Report = $run.Report
    }
}

Export-ModuleMember -Function Invoke-LabGuest, Copy-ToLabGuest, Install-LabTools, Invoke-LabSession,
    Wait-LabGuest, Restart-LabGuest, Save-LabScreenshot, Get-LabAddress, Approve-LabPairing, Invoke-LabPanel, Restore-LabConsole,
    Register-LabClient, Test-LabClientPaired, Update-LabClient, Clear-LabRustyshine, Invoke-LabScenario, Invoke-LabLaunch, Invoke-LabInputScenario, Invoke-LabFrameScenario, Get-LabVm, Start-LabVm, Stop-LabVm, Save-LabCheckpoint,
    Restore-LabCheckpoint, Get-LabViewer, Invoke-LabViewer, Register-LabViewer, Test-LabViewerPaired,
    Invoke-LabViewerInputScenario, Invoke-LabViewerMenuScenario, Invoke-LabViewerFrameScenario, Format-LabViewerSession
