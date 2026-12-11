<#
.SYNOPSIS
How often the threads of a process wake up and how much of a core they take, by thread.

.DESCRIPTION
Takes two snapshots of the process, -Seconds apart, and prints its share of one core, its
context switches a second, and for every thread that woke up its name, the module it
started in, its wakeups a second and its processor time. An idle program should show
next to nothing here: every row is a timer or a poll somebody wrote.

  # Processes that already run (the installed host: its services show without names
  # unless this runs as administrator):
  pwsh -File scripts/profile/Measure-Idle.ps1 -ProcessId (Get-Process rustyshine).Id -Seconds 30
  # Start a program, let it settle, measure it and close it:
  pwsh -File scripts/profile/Measure-Idle.ps1 -Exe ../rustylight/target/release/rustylight.exe `
      -Environment @{ RUSTYLIGHT_PROFILE_DIR = "$env:TEMP/rl-profile" } -Warmup 15 -Seconds 36

Sample-Stacks.ps1 then tells what a busy thread does. For the host installed in the lab
guest see scripts/lab/Measure-LabIdle.ps1.
#>
[CmdletBinding()]
param(
    [int[]]$ProcessId,
    [string]$Exe,
    [hashtable]$Environment = @{},
    [int]$Warmup = 12,
    [int]$Seconds = 20,
    [switch]$Minimize,
    [switch]$Keep,
    [double]$Floor = 0.05
)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class IdleProbe {
  [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenThread(uint access, bool inherit, uint tid);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool CloseHandle(IntPtr h);
  [DllImport("ntdll.dll")] static extern int NtQueryInformationThread(IntPtr h, int cls, out IntPtr info, int len, IntPtr ret);
  [DllImport("kernel32.dll", SetLastError=true)] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr hwnd, int cmd);
  [DllImport("user32.dll")] public static extern IntPtr GetForegroundWindow();
  public static long Start(uint tid) {
    IntPtr h = OpenThread(0x0040, false, tid);
    if (h == IntPtr.Zero) return -1;
    IntPtr addr; int st = NtQueryInformationThread(h, 9, out addr, IntPtr.Size, IntPtr.Zero);
    CloseHandle(h); return st == 0 ? addr.ToInt64() : -2;
  }
  public static string Name(uint tid) {
    IntPtr h = OpenThread(0x0800, false, tid);
    if (h == IntPtr.Zero) return "<denied>";
    IntPtr p; string s = "";
    if (GetThreadDescription(h, out p) >= 0 && p != IntPtr.Zero) { s = Marshal.PtrToStringUni(p); LocalFree(p); }
    CloseHandle(h); return s;
  }
}
'@ -ErrorAction SilentlyContinue

$started = $null
if ($Exe) {
    $saved = @{}
    foreach ($name in $Environment.Keys) { $saved[$name] = [Environment]::GetEnvironmentVariable($name); [Environment]::SetEnvironmentVariable($name, [string]$Environment[$name]) }
    $started = Start-Process -FilePath $Exe -PassThru
    foreach ($name in $saved.Keys) { [Environment]::SetEnvironmentVariable($name, $saved[$name]) }
    $ProcessId = @($started.Id)
    Start-Sleep -Seconds $Warmup
    if ($Minimize) { [void][IdleProbe]::ShowWindow((Get-Process -Id $started.Id).MainWindowHandle, 6); Start-Sleep -Seconds 2 }
}
$filter = ($ProcessId | ForEach-Object { "IDProcess=$_" }) -join ' OR '
$procFilter = ($ProcessId | ForEach-Object { "ProcessId=$_" }) -join ' OR '
function Get-Snapshot {
    @{
        At = Get-Date
        Processes = Get-CimInstance Win32_Process -Filter $procFilter | Select-Object ProcessId, KernelModeTime, UserModeTime, WorkingSetSize
        Threads = Get-CimInstance Win32_PerfRawData_PerfProc_Thread -Filter $filter | Select-Object IDProcess, IDThread, ContextSwitchesPersec, PercentProcessorTime
    }
}
$before = Get-Snapshot
Start-Sleep -Seconds $Seconds
$after = Get-Snapshot
$window = ($after.At - $before.At).TotalSeconds
foreach ($process in $after.Processes) {
    $old = $before.Processes | Where-Object ProcessId -eq $process.ProcessId
    if (-not $old) { continue }
    $cpu = (($process.KernelModeTime + $process.UserModeTime) - ($old.KernelModeTime + $old.UserModeTime)) / 1e7
    $switches = ($after.Threads | Where-Object IDProcess -eq $process.ProcessId | Measure-Object ContextSwitchesPersec -Sum).Sum -
        ($before.Threads | Where-Object IDProcess -eq $process.ProcessId | Measure-Object ContextSwitchesPersec -Sum).Sum
    '{0}: {1:N3} % of a core, {2:N1} wakeups/s, working set {3:N1} MB, window {4:N1} s' -f $process.ProcessId, ($cpu / $window * 100), ($switches / $window), ($process.WorkingSetSize / 1MB), $window
}
$modules = @{}
foreach ($id in $ProcessId) {
    try { $modules[$id] = (Get-Process -Id $id).Modules | ForEach-Object { [pscustomobject]@{ Name = $_.ModuleName; Base = $_.BaseAddress.ToInt64(); End = $_.BaseAddress.ToInt64() + $_.ModuleMemorySize } } } catch { $modules[$id] = @() }
}
$after.Threads | ForEach-Object {
    $thread = $_
    $old = $before.Threads | Where-Object { $_.IDThread -eq $thread.IDThread -and $_.IDProcess -eq $thread.IDProcess }
    if (-not $old) { return }
    $start = [IdleProbe]::Start([uint32]$thread.IDThread)
    $module = $modules[[int]$thread.IDProcess] | Where-Object { $start -ge $_.Base -and $start -lt $_.End } | Select-Object -First 1
    [pscustomobject]@{
        Pid = $thread.IDProcess; Tid = $thread.IDThread; Name = [IdleProbe]::Name([uint32]$thread.IDThread); StartModule = $module.Name
        WakeupsPerS = [math]::Round(($thread.ContextSwitchesPersec - $old.ContextSwitchesPersec) / $window, 2)
        CpuMsPerS = [math]::Round(($thread.PercentProcessorTime - $old.PercentProcessorTime) / 1e4 / $window, 2)
    }
} | Where-Object { $_.WakeupsPerS -ge $Floor } | Sort-Object Pid, @{ e = 'WakeupsPerS'; Descending = $true } | Format-Table -AutoSize | Out-String -Width 200
if ($started -and -not $Keep) {
    [void]$started.CloseMainWindow()
    if (-not $started.WaitForExit(8000)) { $started.Kill() }
}
