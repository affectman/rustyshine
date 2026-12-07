[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Add', 'Remove', 'Check', 'Modes', 'Profile', 'Smoke')][string]$Action,
    [switch]$Compatibility,
    [switch]$Standard,
    [switch]$Hdr,
    [switch]$Persistent
)

$ErrorActionPreference = 'Stop'
if (@($Compatibility, $Standard, $Hdr | Where-Object { $_ }).Count -gt 1) {
    throw 'Choose at most one of -Compatibility, -Standard and -Hdr.'
}
if (($Standard -or $Hdr -or $Persistent) -and $Action -ne 'Profile') {
    throw '-Standard, -Hdr and -Persistent apply only to Profile.'
}
$hardwareId = 'Root\RustyshineVDisplay'
$instanceId = 'RustyshineVDisplay'
$sudoId = 'Root\SudoMaker\SudoVDA'
$monitorPattern = 'DISPLAY\RSV0001\*'
$sessionMonitorPattern = 'DISPLAY\RSV0002\*'

function Get-Adapter([string]$Id) {
    Get-CimInstance Win32_PnPEntity -Filter "PNPDeviceID LIKE 'ROOT%' AND Present = TRUE" |
        Where-Object { $_.HardwareID -contains $Id }
}

function Get-Monitor([string]$Pattern = $monitorPattern) {
    Get-CimInstance Win32_PnPEntity -Filter "PNPClass = 'Monitor' AND Present = TRUE" |
        Where-Object { $_.PNPDeviceID -like $Pattern }
}

function Get-ActiveModes {
    $monitor = @(Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorListedSupportedSourceModes |
        Where-Object { $_.Active -and $_.InstanceName -like $monitorPattern })
    if ($monitor.Count -eq 1) {
        $monitor[0].MonitorSourceModes | Where-Object VerticalRefreshRateDenominator -GT 0
    }
}

function Test-ActiveModes {
    $modes = @(Get-ActiveModes)
    $required = @(@(1920, 1080, 60, 1), @(2560, 1440, 120, 1))
    # WMI is an EDID diagnostic with narrower frequency fields than CCD.
    if ($Compatibility -and $modes.Count -ne 2) {
        return $false
    }
    foreach ($wanted in $required) {
        $width, $height, $rateNumerator, $rateDenominator = $wanted
        $match = $modes | Where-Object {
            $_.HorizontalActivePixels -eq $width -and $_.VerticalActivePixels -eq $height -and
                ([uint64]$_.VerticalRefreshRateNumerator * $rateDenominator) -eq
                ($rateNumerator * [uint64]$_.VerticalRefreshRateDenominator)
        }
        if (!$match) { return $false }
    }
    return $true
}

function Assert-DisplayDescriptor {
    $monitor = @(Get-CimInstance -Namespace root/wmi -ClassName WmiMonitorDescriptorMethods |
        Where-Object { $_.Active -and $_.InstanceName -like $monitorPattern })
    if ($monitor.Count -ne 1) { throw 'Expected one active RSV0001 descriptor.' }

    $extensionCount = if ($Compatibility) { 0 } else { 3 }
    for ($id = 0; $id -le $extensionCount; ++$id) {
        $result = Invoke-CimMethod -InputObject $monitor[0] -MethodName WmiGetMonitorRawEEdidV1Block `
            -Arguments @{ BlockId = [byte]$id }
        $block = $result.BlockContent
        $success = if ($result.ReturnValue -is [bool]) { $result.ReturnValue } else { $result.ReturnValue -eq 0 }
        if (!$success -or $block.Count -ne 128 -or
            ((($block | Measure-Object -Sum).Sum % 256) -ne 0)) {
            throw "Invalid EDID block $id returned by Windows."
        }
        if ($id -eq 0 -and $block[126] -ne $extensionCount) {
            throw 'Windows is exposing a different monitor profile.'
        }
        if ($id -eq 1 -and ($block[0] -ne 0xf0 -or $block[1] -ne 2 -or $block[2] -ne 2)) {
            throw 'The EDID block map does not enumerate both CTA extensions.'
        }
        if ($id -eq 2 -and ($block[0] -ne 2 -or $block[4] -ne 0x48 -or 118 -notin $block[5..12])) {
            throw 'The first CTA extension does not advertise VIC 118 (4K120).'
        }
        if ($id -eq 3 -and $block[0] -ne 2) { throw 'The second CTA extension is missing.' }
    }
}

function Wait-ForDisplayProfile {
    $state = @{ LastError = $null }
    try {
        Wait-Until {
            try {
                if (!(Test-ActiveModes)) { return $false }
                Assert-DisplayDescriptor
                return $true
            } catch {
                $state.LastError = $_
                return $false
            }
        } 'The monitor did not expose the expected modes and EDID for the selected profile.'
    } catch {
        if ($state.LastError) { throw $state.LastError }
        throw
    }
}

function Set-ModeProfile {
    $adapters = @(Get-Adapter $hardwareId)
    if ($adapters.Count -ne 1) { throw 'Expected exactly one Rustyshine adapter.' }

    if (!('RustyshineVDisplay.DeviceConfiguration' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
using Microsoft.Win32;
using Microsoft.Win32.SafeHandles;

namespace RustyshineVDisplay {
    public static class DeviceConfiguration {
        [DllImport("cfgmgr32.dll", CharSet = CharSet.Unicode, ExactSpelling = true)]
        private static extern uint CM_Locate_DevNodeW(out uint device, string id, uint flags);

        [DllImport("cfgmgr32.dll", ExactSpelling = true)]
        private static extern uint CM_Open_DevNode_Key(uint device, uint access, uint profile,
            uint disposition, out SafeRegistryHandle handle, uint flags);

        // A null value removes the setting so the driver uses its default.
        public static void SetValue(string id, string name, int? value) {
            uint device;
            uint status = CM_Locate_DevNodeW(out device, id, 0);
            if (status != 0) throw new InvalidOperationException("CM_Locate_DevNodeW: " + status);

            const uint KeySetValue = 2, OpenExisting = 1, RegistryHardware = 0;
            SafeRegistryHandle handle;
            status = CM_Open_DevNode_Key(device, KeySetValue, 0, OpenExisting, out handle, RegistryHardware);
            if (status != 0) throw new InvalidOperationException("CM_Open_DevNode_Key: " + status);
            using (handle)
            using (RegistryKey key = RegistryKey.FromHandle(handle)) {
                if (value.HasValue) key.SetValue(name, value.Value, RegistryValueKind.DWord);
                else key.DeleteValue(name, false);
            }
        }
    }
}
'@
    }

    # Without a profile switch the driver picks HDR10 where IddCx 1.10 allows it.
    $profile = if ($Hdr) { 2 } elseif ($Compatibility) { 1 } elseif ($Standard) { 0 } else { $null }
    $persistentValue = if ($Persistent) { 1 } else { $null }
    $id = $adapters[0].PNPDeviceID
    [RustyshineVDisplay.DeviceConfiguration]::SetValue($id, 'ModeProfile', $profile)
    [RustyshineVDisplay.DeviceConfiguration]::SetValue($id, 'PersistentMonitor', $persistentValue)
    Invoke-Checked pnputil.exe @('/restart-device', $id)
    if ($Persistent) { Wait-ForDisplayProfile } else { Wait-ForNoMonitor }
}

function Wait-ForNoMonitor {
    Wait-Until {
        $adapters = @(Get-Adapter $hardwareId)
        $adapters.Count -eq 1 -and $adapters[0].ConfigManagerErrorCode -eq 0 -and !(Get-Monitor)
    } 'Expected a healthy adapter without the persistent RSV0001 monitor.'
}

function Invoke-Checked($Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with code $LASTEXITCODE." }
}

function Wait-Until([scriptblock]$Condition, [string]$Failure) {
    $timer = [Diagnostics.Stopwatch]::StartNew()
    do {
        if (& $Condition) { return }
        Start-Sleep -Milliseconds 300
    } while ($timer.Elapsed.TotalSeconds -lt 20)
    throw $Failure
}

function Add-Monitor {
    if (!(Get-Adapter $hardwareId)) {
        Invoke-Checked (Join-Path $PSScriptRoot 'devgen.exe') @('/add', '/bus', 'ROOT',
            '/instanceid', $instanceId, '/hardwareid', $hardwareId)
    }
    Invoke-Checked pnputil.exe @('/add-driver', (Join-Path $PSScriptRoot 'RustyshineVDisplay.inf'), '/install')
    Wait-Until {
        $adapters = @(Get-Adapter $hardwareId)
        $adapters.Count -eq 1 -and $adapters[0].ConfigManagerErrorCode -eq 0
    } 'Expected one healthy Rustyshine adapter.'
    # A fresh adapter shows no monitor until a session leases one.
    Start-Sleep -Seconds 2
    if (Get-Monitor) { throw 'The adapter created a monitor without a lease.' }
    $instance = (Get-Adapter $hardwareId).PNPDeviceID
    $boundInf = (Get-PnpDeviceProperty -InstanceId $instance -KeyName DEVPKEY_Device_DriverInfPath).Data
    $storeInf = (Get-WindowsDriver -Online -Driver $boundInf).OriginalFileName
    $dll = 'rustyshine_vdisplay.dll'
    $expected = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot $dll)).Hash
    $actual = (Get-FileHash -LiteralPath (Join-Path (Split-Path -Parent $storeInf) $dll)).Hash
    if ($actual -ne $expected) { throw "Driver Store DLL differs from this package ($boundInf)." }
    Write-Output "Driver Store SHA-256 $actual ($boundInf)"
}

function Remove-Monitor {
    $adapters = @(Get-Adapter $hardwareId)
    if ($adapters.Count -gt 1) { throw 'Found multiple Rustyshine adapters.' }
    if ($adapters.Count -eq 1) {
        Invoke-Checked pnputil.exe @('/remove-device', $adapters[0].PNPDeviceID, '/subtree')
    }
    Wait-Until {
        !(Get-Adapter $hardwareId) -and !(Get-Monitor) -and !(Get-Monitor $sessionMonitorPattern)
    } 'The Rustyshine adapter or a monitor did not depart.'
}

switch ($Action) {
    'Add' { Add-Monitor }
    'Remove' { Remove-Monitor }
    'Check' {
        Get-Adapter $hardwareId | Select-Object Name, PNPDeviceID, ConfigManagerErrorCode
        Get-Monitor | Select-Object Name, PNPDeviceID, ConfigManagerErrorCode
        Get-Monitor $sessionMonitorPattern | Select-Object Name, PNPDeviceID, ConfigManagerErrorCode
    }
    'Modes' {
        Get-ActiveModes | Select-Object HorizontalActivePixels, VerticalActivePixels,
            VerticalRefreshRateNumerator, VerticalRefreshRateDenominator
    }
    'Profile' { Set-ModeProfile }
    'Smoke' {
        if ((Get-Adapter $hardwareId) -or (Get-Monitor)) { throw 'Start with the Rustyshine adapter removed.' }
        $sudoBefore = @((Get-Adapter $sudoId) | Select-Object PNPDeviceID, ConfigManagerErrorCode | ConvertTo-Json -Compress)
        foreach ($cycle in 1..2) {
            try {
                Add-Monitor
                # The catalog checks below read RSV0001, which exists only on request.
                $script:Persistent = $true
                Set-ModeProfile
                Start-Sleep -Seconds 12
                if (!(Test-ActiveModes)) {
                    throw 'WMI lost the active RSV0001 or one of its modes during the observation window.'
                }
                Assert-DisplayDescriptor
            } finally {
                Remove-Monitor
            }
            Write-Output "PASS cycle $cycle (one active monitor with the expected advertised modes, then removed)"
        }
        $sudoAfter = @((Get-Adapter $sudoId) | Select-Object PNPDeviceID, ConfigManagerErrorCode | ConvertTo-Json -Compress)
        if (($sudoBefore -join '') -cne ($sudoAfter -join '')) { throw 'SudoVDA changed during the smoke test.' }
        if ($sudoBefore.Count) { Write-Output 'PASS SudoVDA adapter state preserved' }
    }
}
