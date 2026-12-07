[CmdletBinding()]
param(
    [Guid]$ClientId = [Guid]::NewGuid(),
    [ValidateRange(1, 3600)][int]$Seconds = 30,
    [switch]$NoRenew,
    [switch]$Hdr,
    # Protocol 2: the monitor's preferred mode. Without it the monitor shows the catalog.
    [ValidateRange(0, 7680)][int]$Width = 0,
    [ValidateRange(0, 4320)][int]$Height = 0,
    [ValidateRange(0, 240)][int]$Refresh = 0,
    # Preferred render GPU as 'HighPart:LowPart' in hex, as the frame worker traces it.
    [ValidatePattern('^[0-9A-Fa-f]{1,8}:[0-9A-Fa-f]{1,8}$')][string]$RenderLuid,
    # Print what the driver supports and exit.
    [switch]$Query,
    # Use the original 24-byte request, as a host from before protocol 2 does.
    [switch]$Protocol1
)

$ErrorActionPreference = 'Stop'
if ($Protocol1 -and ($Width -or $Height -or $Refresh -or $RenderLuid)) {
    throw 'Protocol 1 carries no mode and no render GPU.'
}
if (@($Width, $Height, $Refresh | Where-Object { $_ -ne 0 }).Count -notin 0, 3) {
    throw 'Give -Width, -Height and -Refresh together.'
}
if (!('RustyshineVDisplay.SessionControl' -as [type])) {
    Add-Type -TypeDefinition @'
using System;
using System.ComponentModel;
using System.Runtime.InteropServices;
using Microsoft.Win32.SafeHandles;

namespace RustyshineVDisplay {
    public static class SessionControl {
        private static readonly Guid Interface = new Guid("c1fd9fa0-3c27-4ca2-be83-14ad0b09e8b8");

        [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
        private static extern uint CM_Get_Device_Interface_List_SizeW(out uint size,
            ref Guid interfaceClass, string instanceId, uint flags);

        [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
        private static extern uint CM_Get_Device_Interface_ListW(ref Guid interfaceClass,
            string instanceId, [Out, MarshalAs(UnmanagedType.LPArray, ArraySubType = UnmanagedType.U2)] char[] list,
            uint size, uint flags);

        [DllImport("kernel32.dll", CharSet = CharSet.Unicode, ExactSpelling = true, SetLastError = true)]
        private static extern SafeFileHandle CreateFileW(string name, uint access, uint share,
            IntPtr security, uint disposition, uint flags, IntPtr template);

        [DllImport("kernel32.dll", ExactSpelling = true, SetLastError = true)]
        private static extern bool DeviceIoControl(SafeFileHandle handle, uint code,
            byte[] input, int inputLength, [Out] byte[] output, int outputLength,
            out uint returned, IntPtr overlapped);

        public static SafeFileHandle Open() {
            const uint Present = 0, BufferSmall = 0x1a;
            Guid interfaceClass = Interface;
            for (int tries = 0; tries < 3; ++tries) {
                uint size;
                uint status = CM_Get_Device_Interface_List_SizeW(out size, ref interfaceClass, null, Present);
                if (status != 0) throw new InvalidOperationException("CM_Get_Device_Interface_List_SizeW: " + status);
                if (size == 0 || size > 65536) throw new InvalidOperationException("Invalid interface list size.");
                char[] names = new char[size];
                status = CM_Get_Device_Interface_ListW(ref interfaceClass, null, names, size, Present);
                if (status == BufferSmall) continue;
                if (status != 0) throw new InvalidOperationException("CM_Get_Device_Interface_ListW: " + status);
                string[] paths = new string(names).Split(new char[] { '\0' }, StringSplitOptions.RemoveEmptyEntries);
                if (paths.Length != 1) throw new InvalidOperationException("Expected one running Rustyshine adapter.");
                // A null SECURITY_ATTRIBUTES creates a non-inheritable handle.
                SafeFileHandle handle = CreateFileW(paths[0], 0xc0000000, 3, IntPtr.Zero, 3, 0x80, IntPtr.Zero);
                if (handle.IsInvalid) {
                    int error = Marshal.GetLastWin32Error();
                    handle.Dispose();
                    throw new Win32Exception(error, "Open the Rustyshine session interface");
                }
                return handle;
            }
            throw new InvalidOperationException("The device interface list did not stabilize.");
        }

        public static byte[] Send(SafeFileHandle handle, uint code, byte[] input, int expected) {
            byte[] output = expected == 0 ? null : new byte[expected];
            uint returned;
            if (!DeviceIoControl(handle, code, input, input.Length, output, expected, out returned, IntPtr.Zero))
                throw new Win32Exception(Marshal.GetLastWin32Error(), "Session IOCTL 0x" + code.ToString("x"));
            if (returned != expected) throw new InvalidOperationException("Unexpected session response length.");
            return output;
        }
    }
}
'@
}

function Get-Word([byte[]]$Bytes, [int]$Offset) { [BitConverter]::ToUInt32($Bytes, $Offset) }

$handle = [RustyshineVDisplay.SessionControl]::Open()
try {
    if ($Query) {
        $request = [byte[]]::new(8)
        $request[0] = 2
        $caps = [RustyshineVDisplay.SessionControl]::Send($handle, 0x22e40c, $request, 40)
        $flags = Get-Word $caps 4
        [pscustomobject]@{
            Protocol = Get-Word $caps 0
            Ready = [bool]($flags -band 1)
            Hdr = [bool]($flags -band 2)
            RenderSelect = [bool]($flags -band 4)
            PersistentMonitor = [bool]($flags -band 8)
            Slots = Get-Word $caps 8
            FreeSlots = Get-Word $caps 12
            MaxMode = '{0}x{1}@{2}' -f (Get-Word $caps 16), (Get-Word $caps 20), (Get-Word $caps 24)
            DriverVersion = '{0}.{1}.{2}' -f [BitConverter]::ToUInt16($caps, 28),
                [BitConverter]::ToUInt16($caps, 30), [BitConverter]::ToUInt16($caps, 32)
        } | ConvertTo-Json -Compress
        return
    }
    $version = if ($Protocol1) { 1 } else { 2 }
    $request = [byte[]]::new($(if ($Protocol1) { 24 } else { 48 }))
    $request[0] = $version
    if ($Hdr) { $request[4] = 1 }
    $ClientId.ToByteArray().CopyTo($request, 8)
    if (!$Protocol1) {
        [BitConverter]::GetBytes([uint32]$Width).CopyTo($request, 24)
        [BitConverter]::GetBytes([uint32]$Height).CopyTo($request, 28)
        [BitConverter]::GetBytes([uint32]$Refresh).CopyTo($request, 32)
        [BitConverter]::GetBytes([uint32]$(if ($Refresh) { 1 } else { 0 })).CopyTo($request, 36)
        if ($RenderLuid) {
            $high, $low = $RenderLuid.Split(':') | ForEach-Object { [Convert]::ToUInt32($_, 16) }
            [BitConverter]::GetBytes([uint32]$low).CopyTo($request, 40)
            [BitConverter]::GetBytes([uint32]$high).CopyTo($request, 44)
        }
    }
    $grant = [RustyshineVDisplay.SessionControl]::Send($handle, 0x22e400, $request, 24)
    $leaseId = [BitConverter]::ToUInt64($grant, 8)
    if ((Get-Word $grant 0) -ne $version -or $leaseId -eq 0) {
        throw 'Invalid session grant.'
    }
    [pscustomobject]@{
        OwnerPid = $PID
        ClientId = $ClientId
        LeaseId = $leaseId.ToString()
        TargetId = [BitConverter]::ToUInt32($grant, 4)
        AdapterLow = [BitConverter]::ToUInt32($grant, 16)
        AdapterHigh = [BitConverter]::ToInt32($grant, 20)
    } | ConvertTo-Json -Compress

    if ($NoRenew) {
        # Keep the handle open so a test can distinguish lease expiry from file cleanup.
        Start-Sleep -Seconds $Seconds
    } else {
        $request = [byte[]]::new(16)
        $request[0] = 1
        [BitConverter]::GetBytes($leaseId).CopyTo($request, 8)
        $duration = [TimeSpan]::FromSeconds($Seconds)
        $clock = [Diagnostics.Stopwatch]::StartNew()
        while ($true) {
            $remaining = ($duration - $clock.Elapsed).TotalMilliseconds
            if ($remaining -le 0) { break }
            Start-Sleep -Milliseconds ([int][Math]::Ceiling([Math]::Min(2000, $remaining)))
            if ($clock.Elapsed -lt $duration) {
                [void][RustyshineVDisplay.SessionControl]::Send($handle, 0x22e404, $request, 0)
            }
        }
        [void][RustyshineVDisplay.SessionControl]::Send($handle, 0x22e408, $request, 0)
    }
} finally {
    $handle.Dispose()
}
