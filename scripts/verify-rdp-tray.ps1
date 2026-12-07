# Run from the configured owner's unlocked RDP session on a Windows service installation.
[CmdletBinding()]
param()
$ErrorActionPreference = 'Stop'
if (!('RustyshineTrayCheck' -as [type])) {
Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class RustyshineTrayCheck {
    [StructLayout(LayoutKind.Sequential)]
    struct IconIdentifier { public uint size; public IntPtr window; public uint id; public Guid guid; }
    [StructLayout(LayoutKind.Sequential)]
    struct Rect { public int left, top, right, bottom; }
    [DllImport("kernel32")] public static extern uint WTSGetActiveConsoleSessionId();
    [DllImport("user32", CharSet = CharSet.Unicode)] static extern IntPtr FindWindowEx(IntPtr parent, IntPtr after, string cls, string title);
    [DllImport("user32")] static extern uint GetWindowThreadProcessId(IntPtr window, out uint pid);
    [DllImport("shell32")] static extern int Shell_NotifyIconGetRect(ref IconIdentifier icon, out Rect rect);
    public static bool HasIcon(uint expectedPid) {
        var window = IntPtr.Zero;
        while ((window = FindWindowEx(IntPtr.Zero, window, "Rustyshine.Tray", "Rustyshine")) != IntPtr.Zero) {
            uint pid;
            if (GetWindowThreadProcessId(window, out pid) == 0 || pid != expectedPid) continue;
            var icon = new IconIdentifier { size = (uint)Marshal.SizeOf(typeof(IconIdentifier)), window = window, id = 1 };
            Rect rect;
            if (Shell_NotifyIconGetRect(ref icon, out rect) == 0 && rect.right > rect.left && rect.bottom > rect.top) return true;
        }
        return false;
    }
}
'@
}

$session = (Get-Process -Id $PID).SessionId
$console = [RustyshineTrayCheck]::WTSGetActiveConsoleSessionId()
if ($session -eq $console -or $session -eq 0) { throw 'Run this check from the owner RDP desktop.' }
$record = Get-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Rustyshine\Console'
$panelPid = [BitConverter]::ToUInt32($record.Panel, 0)
if (!$panelPid -or [BitConverter]::ToUInt32($record.Panel, 8) -ne $session -or
    (Get-Process -Id $panelPid).SessionId -ne $session) { throw 'Owner panel is missing from the RDP desktop.' }
if (![RustyshineTrayCheck]::HasIcon($panelPid)) { throw 'Explorer did not register the RDP tray icon.' }
$capturePid = [BitConverter]::ToUInt32($record.Source, 0)
if (!$capturePid -or [BitConverter]::ToUInt32($record.Source, 8) -ne $console -or
    (Get-Process -Id $capturePid).SessionId -ne $console) { throw 'Capture is missing from the physical console.' }

$link = [uri](Get-Content -LiteralPath "$env:LOCALAPPDATA\Rustyshine\service-panel-url" -Raw)
if ($link.Scheme -ne 'http' -or $link.Host -ne '127.0.0.1' -or
    $link.Fragment -notmatch '^#access=([a-f0-9]{32})$') { throw 'Invalid local panel link.' }
$key = $Matches[1]
$stateUrl = [uri]::new($link, '/state')
$client = [Net.WebClient]::new()
$client.Proxy = $null
try {
    try {
        $null = $client.DownloadString($stateUrl)
        throw 'Anonymous request unexpectedly succeeded.'
    } catch [Net.WebException] {
        if ([int]$_.Exception.Response.StatusCode -ne 403) { throw }
    }
    $client.Headers['X-Rustyshine-Access'] = $key
    $state = $client.DownloadString($stateUrl) | ConvertFrom-Json
    if ($state.capabilities.os -ne 'Windows' -or !$state.token) { throw 'Owner panel returned an invalid state.' }
    [pscustomobject]@{ RdpSession = $session; CaptureSession = $console; TrayRegistered = $true
        PanelPort = $link.Port; AnonymousStatus = 403; Displays = @($state.capabilities.displays).Count }
} finally { $client.Dispose() }
