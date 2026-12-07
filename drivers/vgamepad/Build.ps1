[CmdletBinding(DefaultParameterSetName = 'Signed')]
param(
    [Parameter(Mandatory)][string]$WdkRoot,
    [Parameter(ParameterSetName = 'Signed', Mandatory)][ValidatePattern('^[0-9A-Fa-f]{40}$')][string]$SigningThumbprint,
    [Parameter(ParameterSetName = 'Signed')][string]$OutputDirectory = (Join-Path $PSScriptRoot '../../target/vgamepad/lab-package'),
    # RFC 3161 server, so signatures stay valid after the signing certificate expires.
    [Parameter(ParameterSetName = 'Signed')][string]$TimestampUrl,
    [Parameter(ParameterSetName = 'Validate', Mandatory)][switch]$ValidateOnly
)

$ErrorActionPreference = 'Stop'
$WdkRoot = (Resolve-Path -LiteralPath $WdkRoot).Path
$target = [IO.Path]::GetFullPath((Join-Path $PSScriptRoot '../../target/vgamepad'))
$sdk = Join-Path ${env:ProgramFiles(x86)} 'Windows Kits/10/bin/10.0.26100.0/x64'
$kit = '10.0.26100.0'
$inf = 'RustyshineGamepad.inf'
$catalog = 'RustyshineGamepad.cat'
$dll = 'rustyshine_vgamepad.dll'

function Invoke-Checked($Program, [string[]]$Arguments) {
    & $Program @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Program exited with code $LASTEXITCODE." }
}

# Cargo.toml holds the driver version; DriverVer and VERSIONINFO follow it.
$manifest = Get-Content -Raw -LiteralPath (Join-Path $PSScriptRoot 'Cargo.toml')
if ($manifest -notmatch '(?m)^version = "(\d+)\.(\d+)\.(\d+)"') { throw 'No driver version in Cargo.toml.' }
$version = '{0}.{1}.{2}.0' -f $Matches[1], $Matches[2], $Matches[3]
$signArguments = @('sign', '/fd', 'SHA256', '/sha1', $SigningThumbprint)
if ($TimestampUrl) { $signArguments += @('/tr', $TimestampUrl, '/td', 'SHA256') }

$previousWdk = $env:RUSTYSHINE_WDK_ROOT
try {
    $env:RUSTYSHINE_WDK_ROOT = $WdkRoot
    Invoke-Checked cargo @('build', '--locked', '--release', '--features', 'driver',
        '--manifest-path', (Join-Path $PSScriptRoot 'Cargo.toml'), '--target-dir', $target)
    # The lab client that plugs pads from a console, for the lab package only.
    Invoke-Checked cargo @('build', '--locked', '--release', '-p', 'rustyshine-vgamepad-lab',
        '--manifest-path', (Join-Path $PSScriptRoot 'Cargo.toml'), '--target-dir', $target)
} finally {
    $env:RUSTYSHINE_WDK_ROOT = $previousWdk
}

$stagingName = if ($ValidateOnly) { 'unsigned-validation' } else { 'driver-package' }
$staging = New-Item -ItemType Directory -Force -Path (Join-Path $target $stagingName)
Copy-Item -LiteralPath (Join-Path $PSScriptRoot $inf), (Join-Path $target "release/$dll") -Destination $staging
$signTool = Join-Path $sdk 'signtool.exe'
# Today's date keeps a rebuilt package ahead of the one in the Driver Store.
Invoke-Checked (Join-Path $WdkRoot "bin/$kit/x64/stampinf.exe") @('-f', (Join-Path $staging $inf),
    '-d', '*', '-v', $version)
Invoke-Checked (Join-Path $WdkRoot "tools/$kit/x64/infverif.exe") @('/w', (Join-Path $staging $inf))
if (!$ValidateOnly) {
    Invoke-Checked $signTool ($signArguments + (Join-Path $staging $dll))
}
Invoke-Checked (Join-Path $WdkRoot "bin/$kit/x86/Inf2Cat.exe") @("/driver:$staging", '/os:10_GE_X64', '/uselocaltime')
if ($ValidateOnly) {
    Write-Output "Unsigned driver $version validated: $staging"
    return
}
Invoke-Checked $signTool ($signArguments + (Join-Path $staging $catalog))

$output = New-Item -ItemType Directory -Force -Path $OutputDirectory
foreach ($file in $inf, $catalog, $dll) {
    Copy-Item -LiteralPath (Join-Path $staging $file) -Destination $output
}
Copy-Item -LiteralPath (Join-Path $WdkRoot "tools/$kit/x64/devgen.exe"),
    (Join-Path $PSScriptRoot 'Lab.ps1'), (Join-Path $target 'release/pad.exe') -Destination $output
Write-Output "Driver $version package: $output"
