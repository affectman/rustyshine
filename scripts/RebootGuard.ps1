#!/usr/bin/env pwsh
<#
.SYNOPSIS
Let this PC reboot by itself when a remote test leaves it unreachable.

.DESCRIPTION
For a test that can end with a black screen and a dead RDP, with nobody at the PC. Arm the guard,
run the test. When the time is up, the guard looks at what happened since it was armed:

  - Rustyshine opened the owner's desktop for a stream, or
  - RDP reconnected the owner's session, or an RDP session is active right now

Any of these means the PC was reached, and the guard does nothing. Otherwise it restarts Windows
(`shutdown /r /f`). If Windows is still up three minutes later, the second stage restarts it the
hard way, without asking the sessions: open documents are lost either way, as with the power button.

The two stages are scheduled tasks of SYSTEM that delete themselves. Arming asks for administrator
rights once. Disarming needs none: it removes the flag both stages look for.

  pwsh -File scripts/RebootGuard.ps1 -Arm -Minutes 10
  pwsh -File scripts/RebootGuard.ps1 -Disarm
  pwsh -File scripts/RebootGuard.ps1 -Status     # also says what the guard would decide right now
#>
[CmdletBinding()]
param(
    [switch]$Arm,
    [ValidateRange(3, 240)][int]$Minutes = 10,
    [switch]$Disarm,
    [switch]$Status
)
$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:ProgramData 'RustyshineRebootGuard'
$flag = Join-Path $dir 'armed.json'
$tasks = 'RustyshineRebootGuard', 'RustyshineRebootGuardHard'

# What a stage runs, in Windows PowerShell under SYSTEM. It lives in the task itself, not in a
# file: a file that the owner can edit must not be run by SYSTEM.
$guard = @'
$ProgressPreference = 'SilentlyContinue'
$flag = '__FLAG__'
if (-not (Test-Path -LiteralPath $flag)) { 'disarmed'; exit 0 }
$armed = [datetime]::FromFileTimeUtc([long](Get-Content -LiteralPath $flag -Raw | ConvertFrom-Json).armed).ToLocalTime()
$reached = $null
if ((Get-CimInstance Win32_OperatingSystem).LastBootUpTime -gt $armed) { $reached = 'Windows has restarted since' }
if (-not $reached) {
    try {
        if (Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'Rustyshine'; StartTime = $armed } -ErrorAction Stop |
            Where-Object { $_.Message -like 'Console capture opened: \\.\DISPLAY*' } | Select-Object -First 1) { $reached = 'a stream showed the desktop' }
    } catch {}
}
if (-not $reached) {
    try {
        if (Get-WinEvent -FilterHashtable @{ LogName = 'Microsoft-Windows-TerminalServices-LocalSessionManager/Operational'; Id = 25; StartTime = $armed } -ErrorAction Stop |
            Where-Object { $_.Message -match '\d{1,3}(\.\d{1,3}){3}' } | Select-Object -First 1) { $reached = 'RDP reconnected the session' }
    } catch {}
}
if (-not $reached) {
    # The session list itself, not the text of quser: that one is translated.
    Add-Type -TypeDefinition @"
using System; using System.Runtime.InteropServices;
public static class RebootGuardWts {
    [StructLayout(LayoutKind.Sequential)] struct Info { public int Id; [MarshalAs(UnmanagedType.LPWStr)] public string Name; public int State; }
    [DllImport("wtsapi32.dll", CharSet = CharSet.Unicode)] static extern bool WTSEnumerateSessionsW(IntPtr server, int reserved, int version, out IntPtr list, out int count);
    [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr memory);
    public static bool RemoteActive() {
        IntPtr list; int count;
        if (!WTSEnumerateSessionsW(IntPtr.Zero, 0, 1, out list, out count)) return false;
        try {
            int size = Marshal.SizeOf(typeof(Info));
            for (int i = 0; i < count; i++) {
                Info info = (Info)Marshal.PtrToStructure(new IntPtr(list.ToInt64() + (long)i * size), typeof(Info));
                // WTSActive on an RDP station: somebody works in it now.
                if (info.State == 0 && info.Name != null && info.Name.StartsWith("RDP-", StringComparison.OrdinalIgnoreCase)) return true;
            }
        } finally { WTSFreeMemory(list); }
        return false;
    }
}
"@
    if ([RebootGuardWts]::RemoteActive()) { $reached = 'an RDP session is active' }
}
if ($reached) {
    if (-not $dry) { Remove-Item -LiteralPath $flag -Force -ErrorAction SilentlyContinue }
    "no restart: $reached"; exit 0
}
if ($dry) { 'would restart Windows'; exit 0 }
if (-not $hard) {
    & shutdown.exe /r /f /t 0 /c 'Rustyshine reboot guard: the PC was not reached after the test' /d p:4:1
    exit 0
}
Add-Type -TypeDefinition 'using System.Runtime.InteropServices; public static class RebootGuardNt { [DllImport("ntdll.dll")] public static extern int RtlAdjustPrivilege(int privilege, bool enable, bool thread, out bool was); [DllImport("ntdll.dll")] public static extern int NtShutdownSystem(int action); }'
$was = $false
[void][RebootGuardNt]::RtlAdjustPrivilege(19, $true, $false, [ref]$was)   # SeShutdownPrivilege
[void][RebootGuardNt]::NtShutdownSystem(1)                                # ShutdownReboot
'@.Replace('__FLAG__', $flag)

function Get-GuardTasks { Get-ScheduledTask -TaskName $tasks -ErrorAction SilentlyContinue }

function ConvertTo-Stage([string]$Dry, [string]$Hard) {
    [Convert]::ToBase64String([Text.Encoding]::Unicode.GetBytes("`$dry = $Dry; `$hard = $Hard`n$guard"))
}

function Show-Status {
    if (-not (Test-Path -LiteralPath $flag)) {
        'Reboot guard: not armed.'
        return
    }
    $state = Get-Content -LiteralPath $flag -Raw | ConvertFrom-Json
    $at = { param($time) [datetime]::FromFileTimeUtc([long]$time).ToLocalTime().ToString('HH:mm:ss') }
    "Reboot guard: armed at $(& $at $state.armed), restarts Windows at $(& $at $state.fires), the hard way at $(& $at $state.hard)."
    # The tasks of SYSTEM are visible only to an administrator, so arming records them.
    "Tasks registered when armed: $($state.tasks) of 2."
    # The same text and the same shell as the task, only without the restart.
    $decision = & powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand (ConvertTo-Stage '$true' '$false') 2>$null
    "Right now it would decide: $decision"
}

if ($Disarm) {
    Remove-Item -LiteralPath $flag -Force -ErrorAction SilentlyContinue
    'Reboot guard: disarmed. Its tasks do nothing without the flag and delete themselves.'
    return
}
if (-not $Arm) {
    Show-Status
    return
}

$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole(
    [Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {
    $shell = (Get-Process -Id $PID).Path
    Start-Process $shell -Verb RunAs -Wait -WindowStyle Hidden -ArgumentList @(
        '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File', $PSCommandPath, '-Arm', '-Minutes', $Minutes)
    Show-Status
    return
}

New-Item -ItemType Directory -Force -Path $dir | Out-Null
# Anyone signed in may disarm: removing the flag can only cancel a restart.
& icacls.exe $dir /grant '*S-1-5-32-545:(OI)(CI)M' | Out-Null
$now = Get-Date
$fires = $now.AddMinutes($Minutes)
$hardAt = $fires.AddMinutes(3)
Get-GuardTasks | Unregister-ScheduledTask -Confirm:$false
foreach ($stage in @(
        @{ Name = $tasks[0]; At = $fires; Hard = '$false' },
        @{ Name = $tasks[1]; At = $hardAt; Hard = '$true' })) {
    $encoded = ConvertTo-Stage '$false' $stage.Hard
    $action = New-ScheduledTaskAction -Execute 'powershell.exe' `
        -Argument "-NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand $encoded"
    $trigger = New-ScheduledTaskTrigger -Once -At $stage.At
    # An expired task deletes itself, so nothing is left to fire after a later boot.
    $trigger.EndBoundary = $stage.At.AddMinutes(10).ToString('s')
    $settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
        -DeleteExpiredTaskAfter (New-TimeSpan -Minutes 1)
    Register-ScheduledTask -TaskName $stage.Name -Action $action -Trigger $trigger -Settings $settings `
        -User 'SYSTEM' -RunLevel Highest -Force | Out-Null
}
# Times are FILETIME numbers: PowerShell 7 and Windows PowerShell read a date string differently.
[ordered]@{
    armed = $now.ToFileTimeUtc()
    fires = $fires.ToFileTimeUtc()
    hard  = $hardAt.ToFileTimeUtc()
    tasks = @(Get-GuardTasks).Count
} | ConvertTo-Json | Set-Content -LiteralPath $flag -Encoding ascii
Show-Status
