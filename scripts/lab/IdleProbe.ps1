<#
.SYNOPSIS
How often the installed Rustyshine wakes up while nothing streams, as one line per process
and a total. Run it in the guest as administrator.

.DESCRIPTION
Takes two snapshots of every rustyshine.exe, -Seconds apart, and prints for each process its
role, its context switches per second (how often its threads woke up), its share of one
processor core and the threads behind the wakeups by name. The last line is the total:

  TOTAL: 59.5 wakeups/s, 0.052 % of a core over 60 s, 4 processes

A thread that sleeps until something happens costs nothing here; a thread that looks every
40 ms costs 25 wakeups a second for as long as the host is installed.
#>
[CmdletBinding()]
param([int]$Seconds = 40)
$ErrorActionPreference = 'Stop'
# The services run as SYSTEM: their thread names need the debug privilege.
[System.Diagnostics.Process]::EnterDebugMode()
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public static class IdleProbe {
  [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenThread(uint access, bool inherit, uint tid);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  public static string Name(uint tid) {
    IntPtr h = OpenThread(0x0800, false, tid);
    if (h == IntPtr.Zero) return "";
    IntPtr p; string s = "";
    if (GetThreadDescription(h, out p) >= 0 && p != IntPtr.Zero) { s = Marshal.PtrToStringUni(p); LocalFree(p); }
    CloseHandle(h); return s;
  }
}
"@

function Get-Snapshot {
    $processes = Get-CimInstance Win32_Process -Filter "Name='rustyshine.exe'" |
        Select-Object ProcessId, KernelModeTime, UserModeTime, CommandLine, SessionId
    if (-not $processes) { throw 'No rustyshine.exe is running.' }
    $filter = ($processes | ForEach-Object { "IDProcess=$($_.ProcessId)" }) -join ' OR '
    @{
        At        = Get-Date
        Processes = $processes
        Threads   = Get-CimInstance Win32_PerfRawData_PerfProc_Thread -Filter $filter |
            Select-Object IDProcess, IDThread, ContextSwitchesPersec
    }
}

# The numbers are read back by a script on the PC, whatever the guest's language.
$plain = [Globalization.CultureInfo]::InvariantCulture
$before = Get-Snapshot
Start-Sleep -Seconds $Seconds
$after = Get-Snapshot
$window = ($after.At - $before.At).TotalSeconds
$total = 0.0
$totalCpu = 0.0
$count = 0
foreach ($process in $after.Processes) {
    $old = $before.Processes | Where-Object ProcessId -eq $process.ProcessId
    if (-not $old) { continue }
    $count++
    # The role: the first argument, without the owner's SID and the data directory.
    $role = ($process.CommandLine -replace '^.*?rustyshine\.exe"?\s*', '') -replace '\s+S-1-5-\S+', '' -replace '\s+--data-dir.*$', ''
    $cpu = (($process.KernelModeTime + $process.UserModeTime) - ($old.KernelModeTime + $old.UserModeTime)) / 1e7 / $window * 100
    $threads = foreach ($thread in ($after.Threads | Where-Object IDProcess -eq $process.ProcessId)) {
        $was = $before.Threads | Where-Object { $_.IDThread -eq $thread.IDThread -and $_.IDProcess -eq $thread.IDProcess }
        if (-not $was) { continue }
        [pscustomobject]@{
            Name    = [IdleProbe]::Name([uint32]$thread.IDThread)
            Wakeups = ($thread.ContextSwitchesPersec - $was.ContextSwitchesPersec) / $window
        }
    }
    $wakeups = ($threads | Measure-Object Wakeups -Sum).Sum
    $total += $wakeups
    $totalCpu += $cpu
    $busiest = ($threads | Where-Object { $_.Wakeups -ge 0.3 } | Sort-Object Wakeups -Descending | ForEach-Object {
            [string]::Format($plain, '{0} {1:F1}', $(if ($_.Name) { $_.Name } else { '?' }), $_.Wakeups)
        }) -join ', '
    [string]::Format($plain, '{0,-24} session {1}: {2,6:F1} wakeups/s, {3:F3} % of a core  [{4}]', $role.Trim(), $process.SessionId, $wakeups, $cpu, $busiest)
}
[string]::Format($plain, 'TOTAL: {0:F1} wakeups/s, {1:F3} % of a core over {2:F0} s, {3} processes', $total, $totalCpu, $window, $count)
