<#
.SYNOPSIS
Sample the call stacks of a process of this user and print the most common ones.

.DESCRIPTION
A profiler for a machine without one and without administrator rights: SuspendThread,
GetThreadContext and dbghelp's StackWalk64, about a thousand samples a second, with the
symbols of the PDB beside the executable (a release build keeps function names there).
It answers "what does this thread do when it wakes up": most samples of a thread that
sleeps are its wait, and -Busy leaves those out.

  # What wakes the main thread of an idle process, by function:
  pwsh -File scripts/profile/Sample-Stacks.ps1 -ProcessId 1234 -ThreadName main -Samples 4000 -Depth 60 -Busy -Inclusive -Top 60
  # The commonest whole stacks of one thread:
  pwsh -File scripts/profile/Sample-Stacks.ps1 -ProcessId 1234 -ThreadId 5678 -Depth 20 -Top 8

The services of an installed host run as SYSTEM and cannot be sampled this way; the
capture worker and the owner's panel, which run as the owner, can. Find the busy threads
first with Measure-Idle.ps1.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][int]$ProcessId,
    [uint32]$ThreadId,
    [string]$ThreadName,
    [int]$Samples = 3000,
    [int]$Depth = 14,
    [int]$Top = 12,
    # Leave out the stacks whose innermost frame is a wait in the kernel.
    [switch]$Busy,
    # Count functions over the samples instead of printing whole stacks.
    [switch]$Inclusive,
    # Only the functions (with -Inclusive) or the stacks whose text matches.
    [string]$Match,
    [string]$SymbolPath
)
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class StackSampler {
  [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
  [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenThread(uint access, bool inherit, uint tid);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern uint SuspendThread(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern uint ResumeThread(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool GetThreadContext(IntPtr h, IntPtr context);
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern IntPtr LoadLibraryW(string name);
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Ansi)] static extern IntPtr GetProcAddress(IntPtr module, string name);
  [DllImport("kernel32.dll", SetLastError=true)] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  [DllImport("dbghelp.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern bool SymInitializeW(IntPtr process, string path, bool invade);
  [DllImport("dbghelp.dll")] static extern uint SymSetOptions(uint options);
  [DllImport("dbghelp.dll", SetLastError=true)] static extern bool StackWalk64(uint machine, IntPtr process, IntPtr thread, IntPtr frame, IntPtr context, IntPtr read, IntPtr table, IntPtr moduleBase, IntPtr translate);
  [DllImport("dbghelp.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern bool SymFromAddrW(IntPtr process, ulong address, out ulong displacement, IntPtr symbol);
  [DllImport("dbghelp.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern bool SymGetModuleInfoW64(IntPtr process, ulong address, IntPtr info);
  [DllImport("dbghelp.dll")] static extern bool SymCleanup(IntPtr process);

  static IntPtr process, tableAccess, moduleBase;
  static readonly Dictionary<ulong, string> names = new Dictionary<ulong, string>();

  public static string ThreadName(uint tid) {
    IntPtr h = OpenThread(0x0800, false, tid);
    if (h == IntPtr.Zero) return "";
    IntPtr p; string s = "";
    if (GetThreadDescription(h, out p) >= 0 && p != IntPtr.Zero) { s = Marshal.PtrToStringUni(p); LocalFree(p); }
    CloseHandle(h); return s;
  }

  public static void Open(int pid, string symbols) {
    process = OpenProcess(0x0410, false, pid); // QUERY_INFORMATION | VM_READ
    if (process == IntPtr.Zero) throw new Exception("OpenProcess " + Marshal.GetLastWin32Error());
    SymSetOptions(0x2 | 0x4 | 0x10); // UNDNAME | DEFERRED_LOADS | LOAD_LINES
    if (!SymInitializeW(process, symbols, true)) throw new Exception("SymInitialize " + Marshal.GetLastWin32Error());
    IntPtr dbghelp = LoadLibraryW("dbghelp.dll");
    tableAccess = GetProcAddress(dbghelp, "SymFunctionTableAccess64");
    moduleBase = GetProcAddress(dbghelp, "SymGetModuleBase64");
  }

  public static void Close() { SymCleanup(process); CloseHandle(process); }

  // The return addresses of one sample, innermost first; empty when the thread could not be read.
  public static ulong[] Sample(uint tid, int depth) {
    IntPtr thread = OpenThread(0x0002 | 0x0008 | 0x0040, false, tid);
    if (thread == IntPtr.Zero) return new ulong[0];
    IntPtr raw = Marshal.AllocHGlobal(1232 + 32);
    IntPtr context = new IntPtr((raw.ToInt64() + 15) & ~15L);
    IntPtr frame = Marshal.AllocHGlobal(1024);
    var found = new List<ulong>();
    try {
      for (int i = 0; i < 1232; i += 8) Marshal.WriteInt64(context, i, 0);
      for (int i = 0; i < 1024; i += 8) Marshal.WriteInt64(frame, i, 0);
      Marshal.WriteInt32(context, 0x30, 0x10000B); // CONTEXT_AMD64 | CONTROL | INTEGER | FLOATING_POINT
      if (SuspendThread(thread) == 0xFFFFFFFF) return new ulong[0];
      try {
        if (!GetThreadContext(thread, context)) return new ulong[0];
        Marshal.WriteInt64(frame, 0, Marshal.ReadInt64(context, 0xF8));  // AddrPC = Rip
        Marshal.WriteInt32(frame, 12, 3);
        Marshal.WriteInt64(frame, 32, Marshal.ReadInt64(context, 0xA0)); // AddrFrame = Rbp
        Marshal.WriteInt32(frame, 44, 3);
        Marshal.WriteInt64(frame, 48, Marshal.ReadInt64(context, 0x98)); // AddrStack = Rsp
        Marshal.WriteInt32(frame, 60, 3);
        while (found.Count < depth && StackWalk64(0x8664, process, thread, frame, context, IntPtr.Zero, tableAccess, moduleBase, IntPtr.Zero)) {
          ulong pc = (ulong)Marshal.ReadInt64(frame, 0);
          if (pc == 0) break;
          found.Add(pc);
        }
      } finally { ResumeThread(thread); }
    } finally { Marshal.FreeHGlobal(raw); Marshal.FreeHGlobal(frame); CloseHandle(thread); }
    return found.ToArray();
  }

  public static string Name(ulong address) {
    string known;
    if (names.TryGetValue(address, out known)) return known;
    IntPtr symbol = Marshal.AllocHGlobal(88 + 1024 * 2);
    IntPtr module = Marshal.AllocHGlobal(4096);
    string text;
    try {
      for (int i = 0; i < 88; i += 4) Marshal.WriteInt32(symbol, i, 0);
      Marshal.WriteInt32(symbol, 0, 88);
      Marshal.WriteInt32(symbol, 80, 1000);
      string image = "?";
      for (int i = 0; i < 4096; i += 4) Marshal.WriteInt32(module, i, 0);
      Marshal.WriteInt32(module, 0, 3264); // IMAGEHLP_MODULEW64
      if (SymGetModuleInfoW64(process, address, module)) image = Marshal.PtrToStringUni(new IntPtr(module.ToInt64() + 36), 32).Split('\0')[0];
      ulong displacement;
      if (SymFromAddrW(process, address, out displacement, symbol)) {
        int length = Marshal.ReadInt32(symbol, 76);
        text = image + "!" + Marshal.PtrToStringUni(new IntPtr(symbol.ToInt64() + 84), Math.Min(length, 1000));
      } else {
        text = image + "!0x" + address.ToString("X");
      }
    } finally { Marshal.FreeHGlobal(symbol); Marshal.FreeHGlobal(module); }
    names[address] = text;
    return text;
  }
}
'@ -ErrorAction SilentlyContinue

$target = Get-Process -Id $ProcessId
if (-not $SymbolPath) { $SymbolPath = Split-Path $target.Path }
[StackSampler]::Open($ProcessId, $SymbolPath)
try {
    $threads = @($target.Threads | ForEach-Object { [uint32]$_.Id })
    if ($ThreadId) { $threads = @($ThreadId) }
    elseif ($ThreadName) { $threads = @($threads | Where-Object { [StackSampler]::ThreadName($_) -eq $ThreadName }) }
    if (-not $threads) { throw 'No such thread' }
    $counts = @{}
    $taken = 0
    $watch = [Diagnostics.Stopwatch]::StartNew()
    for ($i = 0; $i -lt $Samples; $i++) {
        foreach ($thread in $threads) {
            $frames = [StackSampler]::Sample($thread, $Depth)
            if ($frames.Length -eq 0) { continue }
            $taken++
            $key = ($frames | ForEach-Object { $_.ToString() }) -join ' '
            $counts[$key] = 1 + [int]$counts[$key]
        }
        [Threading.Thread]::Sleep(1)
    }
    "$taken samples of $($threads.Count) thread(s) in $([math]::Round($watch.Elapsed.TotalSeconds, 1)) s"
    $waits = 'NtWaitFor|NtDelayExecution|NtUserMsgWaitForMultipleObjectsEx|NtRemoveIoCompletion|NtUserGetMessage|ZwWaitFor|NtWaitForAlertByThreadId|NtWaitForWorkViaWorkerFactory|NtSignalAndWait'
    $rows = foreach ($entry in $counts.GetEnumerator()) {
        $names = $entry.Key -split ' ' | ForEach-Object { [StackSampler]::Name([uint64]$_) }
        [pscustomobject]@{ Count = $entry.Value; Waiting = ($names[0] -match $waits); Stack = $names }
    }
    if ($Busy) {
        $awake = @($rows | Where-Object { -not $_.Waiting })
        "$(($awake | Measure-Object Count -Sum).Sum) of them outside a kernel wait"
        $rows = $awake
    }
    if ($Inclusive) {
        # How many of the samples have each function anywhere on the stack.
        $functions = @{}
        foreach ($row in $rows) {
            foreach ($name in ($row.Stack | Select-Object -Unique)) { $functions[$name] = $row.Count + [int]$functions[$name] }
        }
        $functions.GetEnumerator() | Where-Object { -not $Match -or $_.Key -match $Match } | Sort-Object Value -Descending |
            Select-Object -First $Top | ForEach-Object { '{0,6}  {1}' -f $_.Value, ($_.Key.Substring(0, [math]::Min(230, $_.Key.Length))) }
    } else {
        $rows | Where-Object { -not $Match -or ($_.Stack -join "`n") -match $Match } | Sort-Object Count -Descending | Select-Object -First $Top | ForEach-Object {
            ''
            "== $($_.Count) samples"
            $_.Stack | ForEach-Object { "   $($_.Substring(0, [math]::Min(230, $_.Length)))" }
        }
    }
} finally {
    [StackSampler]::Close()
}
