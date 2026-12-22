[CmdletBinding()]
param(
    [Parameter(Mandatory)][ValidateSet('Add', 'Remove', 'Purge', 'Check', 'Smoke', 'XboxIds')][string]$Action,
    # XboxIds: hardware IDs for the Xbox pad's HID device. None restores the built-in ones.
    [string[]]$Ids
)

$ErrorActionPreference = 'Stop'
$hardwareId = 'Root\RustyshineGamepad'
$instanceId = 'RustyshineGamepad'
$inf = 'RustyshineGamepad.inf'
$dll = 'rustyshine_vgamepad.dll'

function Get-Hub {
    Get-CimInstance Win32_PnPEntity -Filter "PNPDeviceID LIKE 'ROOT%' AND Present = TRUE" |
        Where-Object { $_.HardwareID -contains $hardwareId }
}

# HID devices the hub created: the pads, and the game controllers on top of them.
function Get-Pads {
    $hub = @(Get-Hub)
    if ($hub.Count -ne 1) { return }
    $children = (Get-PnpDeviceProperty -InstanceId $hub[0].PNPDeviceID -KeyName DEVPKEY_Device_Children -ErrorAction SilentlyContinue).Data
    foreach ($child in @($children)) {
        if (!$child) { continue }
        Get-PnpDevice -InstanceId $child -ErrorAction SilentlyContinue
        $collections = (Get-PnpDeviceProperty -InstanceId $child -KeyName DEVPKEY_Device_Children -ErrorAction SilentlyContinue).Data
        foreach ($collection in @($collections)) {
            if ($collection) { Get-PnpDevice -InstanceId $collection -ErrorAction SilentlyContinue }
        }
    }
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

function Add-Hub {
    if (!(Get-Hub)) {
        Invoke-Checked (Join-Path $PSScriptRoot 'devgen.exe') @('/add', '/bus', 'ROOT',
            '/instanceid', $instanceId, '/hardwareid', $hardwareId)
    }
    Invoke-Checked pnputil.exe @('/add-driver', (Join-Path $PSScriptRoot $inf), '/install')
    Wait-Until {
        $hubs = @(Get-Hub)
        $hubs.Count -eq 1 -and $hubs[0].ConfigManagerErrorCode -eq 0
    } 'Expected one healthy Rustyshine gamepad hub.'
    if (Get-Pads) { throw 'The hub created a pad nobody asked for.' }
    $instance = (Get-Hub).PNPDeviceID
    $boundInf = (Get-PnpDeviceProperty -InstanceId $instance -KeyName DEVPKEY_Device_DriverInfPath).Data
    $storeInf = (Get-WindowsDriver -Online -Driver $boundInf).OriginalFileName
    $expected = (Get-FileHash -LiteralPath (Join-Path $PSScriptRoot $dll)).Hash
    $actual = (Get-FileHash -LiteralPath (Join-Path (Split-Path -Parent $storeInf) $dll)).Hash
    if ($actual -ne $expected) { throw "Driver Store DLL differs from this package ($boundInf)." }
    Write-Output "Driver Store SHA-256 $actual ($boundInf)"
}

function Remove-Hub {
    $hubs = @(Get-Hub)
    if ($hubs.Count -gt 1) { throw 'Found multiple Rustyshine gamepad hubs.' }
    if ($hubs.Count -eq 1) {
        Invoke-Checked pnputil.exe @('/remove-device', $hubs[0].PNPDeviceID, '/subtree')
    }
    Wait-Until { !(Get-Hub) } 'The Rustyshine gamepad hub did not depart.'
}

# Remove the hub and every copy of this driver in the Driver Store.
function Remove-Packages {
    Remove-Hub
    Get-WindowsDriver -Online | Where-Object { (Split-Path -Leaf $_.OriginalFileName) -eq $inf.ToLower() } |
        ForEach-Object { Invoke-Checked pnputil.exe @('/delete-driver', $_.Driver, '/uninstall', '/force') }
}

function Set-XboxIds {
    $hub = @(Get-Hub)
    if ($hub.Count -ne 1) { throw 'Expected exactly one Rustyshine gamepad hub.' }
    $key = "HKLM:\SYSTEM\CurrentControlSet\Enum\$($hub[0].PNPDeviceID)\Device Parameters"
    if ($Ids) {
        New-ItemProperty -LiteralPath $key -Name XboxHardwareIds -PropertyType MultiString -Value $Ids -Force | Out-Null
    } else {
        Remove-ItemProperty -LiteralPath $key -Name XboxHardwareIds -ErrorAction SilentlyContinue
    }
    Invoke-Checked pnputil.exe @('/restart-device', $hub[0].PNPDeviceID)
}

switch ($Action) {
    'Add' { Add-Hub }
    'Remove' { Remove-Hub }
    'Purge' { Remove-Packages }
    'XboxIds' { Set-XboxIds }
    'Check' {
        Get-Hub | Select-Object Name, PNPDeviceID, ConfigManagerErrorCode
        Get-Pads | Select-Object Class, FriendlyName, InstanceId, Status, Problem |
            Format-Table -AutoSize | Out-String -Width 220
        Select-String -Path "$env:WINDIR\INF\xinputhid.inf" -Pattern 'HID\\VID_045E&PID_0B13&IG_00' -Quiet |
            ForEach-Object { "xinputhid.inf lists 045E:0B13: $_" }
    }
    'Smoke' {
        if (Get-Hub) { throw 'Start with the Rustyshine gamepad hub removed.' }
        foreach ($cycle in 1..2) {
            try {
                Add-Hub
                foreach ($pad in 'xbox', 'ds4', 'dualsense') {
                    Invoke-Checked (Join-Path $PSScriptRoot 'pad.exe') @($pad)
                }
                if (Get-Pads) { throw 'A pad outlived its control handle.' }
            } finally {
                Remove-Hub
            }
            Write-Output "PASS cycle $cycle"
        }
    }
}
