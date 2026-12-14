<#
.SYNOPSIS
What every rustyshine.exe in the guest holds: handles by object type, threads and private memory.
Run it in the guest as administrator.

.DESCRIPTION
One line per process:

  console-worker|10416|316|31|52428800|Event=88;File=21;Key=12;Thread=31;...

role, process id, handle count, thread count, private bytes, then the handles of the process by
object type. The types come from the kernel's own handle table (NtQuerySystemInformation with
SystemExtendedHandleInformation), so they add up to the handle count up to the moment between
the two readings.

With -Detail the probe lists the handles of one type in the processes of one role instead, one
line each: role, process id, handle value, granted access and what the handle points at where
that can be read without waiting on it (an object's name, a disk file's path, a thread's id,
owner and name, a process's id).

  & C:\lab\tools\HandleProbe.ps1
  & C:\lab\tools\HandleProbe.ps1 -Detail Event -Role console-worker
#>
[CmdletBinding()]
param(
    [string]$Detail,
    [string]$Role
)
$ErrorActionPreference = 'Stop'
# The services run as SYSTEM: their handles need the debug privilege to be duplicated.
[System.Diagnostics.Process]::EnterDebugMode()
Add-Type -TypeDefinition @"
using System;
using System.Collections.Generic;
using System.Runtime.InteropServices;
using System.Text;
public static class HandleProbe {
  [DllImport("ntdll.dll")] static extern int NtQuerySystemInformation(int cls, IntPtr buf, int len, out int ret);
  [DllImport("ntdll.dll")] static extern int NtQueryObject(IntPtr h, int cls, IntPtr buf, int len, out int ret);
  [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool CloseHandle(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern IntPtr GetCurrentProcess();
  [DllImport("kernel32.dll", SetLastError=true)] static extern bool DuplicateHandle(IntPtr sp, IntPtr sh, IntPtr tp, out IntPtr th, uint access, bool inherit, uint options);
  [DllImport("kernel32.dll", SetLastError=true)] static extern uint GetFileType(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true, CharSet=CharSet.Unicode)] static extern uint GetFinalPathNameByHandleW(IntPtr h, StringBuilder path, uint len, uint flags);
  [DllImport("kernel32.dll", SetLastError=true)] static extern uint GetThreadId(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern uint GetProcessIdOfThread(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern uint GetProcessId(IntPtr h);
  [DllImport("kernel32.dll", SetLastError=true)] static extern int GetThreadDescription(IntPtr h, out IntPtr desc);
  [DllImport("kernel32.dll")] static extern IntPtr LocalFree(IntPtr p);
  const int Mismatch = unchecked((int)0xC0000004);

  public struct Entry { public long Pid; public long Handle; public uint Access; public int Type; }

  /// Object type index -> name, from ObjectTypesInformation (each record carries its TypeIndex).
  public static Dictionary<int, string> Types() {
    int len = 1 << 16;
    while (true) {
      IntPtr buf = Marshal.AllocHGlobal(len);
      try {
        int ret;
        int st = NtQueryObject(IntPtr.Zero, 3, buf, len, out ret);
        if (st == Mismatch) { len = Math.Max(len * 2, ret); continue; }
        if (st != 0) throw new Exception("NtQueryObject(ObjectTypesInformation) 0x" + st.ToString("x8"));
        var map = new Dictionary<int, string>();
        int count = Marshal.ReadInt32(buf);
        long p = buf.ToInt64() + IntPtr.Size;
        for (int i = 0; i < count; i++) {
          int length = (ushort)Marshal.ReadInt16(new IntPtr(p));
          int maximum = (ushort)Marshal.ReadInt16(new IntPtr(p + 2));
          IntPtr name = Marshal.ReadIntPtr(new IntPtr(p + 8));
          int index = Marshal.ReadByte(new IntPtr(p + 90));
          map[index] = Marshal.PtrToStringUni(name, length / 2);
          long size = 104 + maximum;
          p += (size + IntPtr.Size - 1) & ~(long)(IntPtr.Size - 1);
        }
        return map;
      } finally { Marshal.FreeHGlobal(buf); }
    }
  }

  /// Every handle of the given processes, from SystemExtendedHandleInformation.
  public static List<Entry> Handles(long[] pids) {
    var wanted = new HashSet<long>(pids);
    int len = 1 << 22;
    while (true) {
      IntPtr buf = Marshal.AllocHGlobal(len);
      try {
        int ret;
        int st = NtQuerySystemInformation(64, buf, len, out ret);
        if (st == Mismatch) { len = Math.Max(len * 2, ret + (1 << 20)); continue; }
        if (st != 0) throw new Exception("NtQuerySystemInformation(SystemExtendedHandleInformation) 0x" + st.ToString("x8"));
        long n = Marshal.ReadInt64(buf);
        long first = buf.ToInt64() + 16;
        var list = new List<Entry>();
        for (long i = 0; i < n; i++) {
          long e = first + i * 40;
          long pid = Marshal.ReadInt64(new IntPtr(e + 8));
          if (!wanted.Contains(pid)) continue;
          list.Add(new Entry {
            Pid = pid,
            Handle = Marshal.ReadInt64(new IntPtr(e + 16)),
            Access = (uint)Marshal.ReadInt32(new IntPtr(e + 24)),
            Type = (ushort)Marshal.ReadInt16(new IntPtr(e + 30)),
          });
        }
        return list;
      } finally { Marshal.FreeHGlobal(buf); }
    }
  }

  static string ObjectName(IntPtr h) {
    int len = 4096;
    IntPtr buf = Marshal.AllocHGlobal(len);
    try {
      int ret;
      if (NtQueryObject(h, 1, buf, len, out ret) != 0) return "";
      int length = (ushort)Marshal.ReadInt16(buf);
      IntPtr text = Marshal.ReadIntPtr(new IntPtr(buf.ToInt64() + 8));
      return length == 0 || text == IntPtr.Zero ? "" : Marshal.PtrToStringUni(text, length / 2);
    } finally { Marshal.FreeHGlobal(buf); }
  }

  /// What a handle of another process points at, read through a duplicate. Never waits on a
  /// pipe: a file handle is named only when it is a disk file.
  public static string Describe(long pid, long handle, string type) {
    IntPtr process = OpenProcess(0x0040, false, (int)pid);
    if (process == IntPtr.Zero) return "(no access)";
    try {
      IntPtr copy;
      if (!DuplicateHandle(process, new IntPtr(handle), GetCurrentProcess(), out copy, 0, false, 2)) return "(cannot duplicate)";
      try {
        switch (type) {
          case "File":
            if (GetFileType(copy) != 1) return "(not a disk file)";
            var path = new StringBuilder(1024);
            return GetFinalPathNameByHandleW(copy, path, 1024, 0) > 0 ? path.ToString() : "";
          case "Thread": {
            IntPtr desc; string name = "";
            if (GetThreadDescription(copy, out desc) >= 0 && desc != IntPtr.Zero) { name = Marshal.PtrToStringUni(desc); LocalFree(desc); }
            return "thread " + GetThreadId(copy) + " of process " + GetProcessIdOfThread(copy) + " '" + name + "'";
          }
          case "Process":
            return "process " + GetProcessId(copy);
          default:
            return ObjectName(copy);
        }
      } finally { CloseHandle(copy); }
    } finally { CloseHandle(process); }
  }
}
"@

$processes = @(Get-CimInstance Win32_Process -Filter "Name = 'rustyshine.exe'" | ForEach-Object {
    $role = if ($_.CommandLine -match '--(network-service|console-service|console-worker|owner-panel|session-input)') { $Matches[1] } else { 'host' }
    [pscustomobject]@{ Role = $role; Id = [int]$_.ProcessId; Handles = $_.HandleCount; Threads = $_.ThreadCount; Private = $_.PrivatePageCount }
})
if (-not $processes) { return }
$types = [HandleProbe]::Types()
$handles = [HandleProbe]::Handles([long[]]@($processes.Id))
$typeName = { param($index) if ($types.ContainsKey($index)) { $types[$index] } else { "type$index" } }

if ($Detail) {
    foreach ($process in $processes | Where-Object { -not $Role -or $_.Role -eq $Role }) {
        foreach ($entry in $handles | Where-Object { $_.Pid -eq $process.Id -and (& $typeName $_.Type) -eq $Detail }) {
            $what = [HandleProbe]::Describe($entry.Pid, $entry.Handle, $Detail)
            '{0}|{1}|0x{2:x}|0x{3:x8}|{4}' -f $process.Role, $process.Id, $entry.Handle, $entry.Access, $what
        }
    }
    return
}

foreach ($process in $processes) {
    $byType = $handles | Where-Object Pid -eq $process.Id | Group-Object { & $typeName $_.Type } | Sort-Object Name |
        ForEach-Object { '{0}={1}' -f $_.Name, $_.Count }
    '{0}|{1}|{2}|{3}|{4}|{5}' -f $process.Role, $process.Id, $process.Handles, $process.Threads, $process.Private, ($byType -join ';')
}
