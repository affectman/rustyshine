<#
.SYNOPSIS
Build and sign the driver packages that Setup installs: Rustyshine Virtual
Display and Rustyshine Virtual Gamepads.

.DESCRIPTION
Fetches the pinned WDK NuGet package into a cache outside target/, so cargo clean
does not remove it, builds each driver with its drivers/<name>/Build.ps1, signs
the DLL and the catalog with the publisher certificate (see driver-certificate.ps1)
and an RFC 3161 timestamp, and leaves the four files Setup needs per driver in
target/vdisplay/package and target/vgamepad/package, which package.ps1 reads.

-Only builds one of them. A driver that did not change keeps the signed package of the
last release, byte for byte: Windows then has nothing to install again. Copy it from
Rustyshine/drivers/<name> in the release's zip to target/<name>/package.

-Lab signs with a throwaway two-day certificate instead, for a test machine that
trusts it by hand. Such a package must never be released.
#>
[CmdletBinding()]
param(
    [string]$Cache = (Join-Path $env:LOCALAPPDATA 'Rustyshine-build'),
    [string]$TimestampUrl = 'http://timestamp.digicert.com',
    [ValidateSet('vdisplay', 'vgamepad')][string[]]$Only = @('vdisplay', 'vgamepad'),
    [switch]$Lab
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
$wdkVersion = '10.0.26100.6584'
$wdkSha256 = 'C393D03DFB640B5C92F546B32F6770EF68CD3AAF691956E7D66D8E2C28A1B55E'
# Each driver folder and the package files package.ps1 picks up.
$drivers = @(
    @{ Name = 'vdisplay'; Files = 'RustyshineVDisplay.inf', 'RustyshineVDisplay.cat', 'rustyshine_vdisplay.dll' },
    @{ Name = 'vgamepad'; Files = 'RustyshineGamepad.inf', 'RustyshineGamepad.cat', 'rustyshine_vgamepad.dll' }
) | Where-Object { $_.Name -in $Only }

function Get-Wdk {
    $wdk = Join-Path $Cache "wdk/$wdkVersion"
    $content = Join-Path $wdk 'c'
    if (Test-Path -LiteralPath (Join-Path $content 'Include')) { return $content }
    $package = Join-Path $Cache "wdk/Microsoft.Windows.WDK.x64.$wdkVersion.nupkg"
    if (!(Test-Path -LiteralPath $package)) {
        New-Item -ItemType Directory -Force (Split-Path $package) | Out-Null
        $partial = "$package.partial"
        Invoke-WebRequest "https://www.nuget.org/api/v2/package/Microsoft.Windows.WDK.x64/$wdkVersion" -OutFile $partial
        Move-Item -LiteralPath $partial -Destination $package
    }
    $actual = (Get-FileHash -LiteralPath $package -Algorithm SHA256).Hash
    if ($actual -ne $wdkSha256) {
        Remove-Item -LiteralPath $package
        throw "WDK package hash $actual differs from the pinned $wdkSha256"
    }
    Expand-Archive -LiteralPath $package -DestinationPath $wdk -Force
    $content
}

$wdk = Get-Wdk
$labCert = $null
try {
    if ($Lab) {
        $labCert = New-SelfSignedCertificate -Subject 'CN=Rustyshine Drivers Lab' -Type CodeSigningCert `
            -KeyExportPolicy NonExportable -CertStoreLocation Cert:/CurrentUser/My -NotAfter (Get-Date).AddDays(2)
        $thumbprint = $labCert.Thumbprint
        $publisher = $labCert
    } else {
        $thumbprint = & (Join-Path $PSScriptRoot 'driver-certificate.ps1')
        $publisher = Get-Item "Cert:/CurrentUser/My/$thumbprint"
        $committed = Join-Path $root 'drivers/vdisplay/rustyshine-driver.cer'
        if (!(Test-Path -LiteralPath $committed)) { throw "Missing $committed. Run driver-certificate.ps1 -Create once." }
        $publicHash = (Get-FileHash -LiteralPath $committed -Algorithm SHA1).Hash
        if ($publicHash -ne $thumbprint) { throw "$committed is not the certificate $thumbprint." }
    }
    foreach ($driver in $drivers) {
        $build = Join-Path $root "drivers/$($driver.Name)/Build.ps1"
        $signed = Join-Path $root "target/$($driver.Name)/signed"
        if ($Lab) {
            & $build -WdkRoot $wdk -SigningThumbprint $thumbprint -OutputDirectory $signed
        } else {
            & $build -WdkRoot $wdk -SigningThumbprint $thumbprint -TimestampUrl $TimestampUrl -OutputDirectory $signed
        }
        if ($LASTEXITCODE) { throw "$($driver.Name) build failed" }
        $output = (New-Item -ItemType Directory -Force (Join-Path $root "target/$($driver.Name)/package")).FullName
        Get-ChildItem -LiteralPath $output -File | Remove-Item
        foreach ($file in $driver.Files) { Copy-Item -LiteralPath (Join-Path $signed $file) -Destination $output }
        [IO.File]::WriteAllBytes((Join-Path $output 'rustyshine-driver.cer'),
            $publisher.Export([Security.Cryptography.X509Certificates.X509ContentType]::Cert))
        foreach ($file in $driver.Files | Where-Object { $_ -match '\.(dll|cat)$' }) {
            $signature = Get-AuthenticodeSignature -LiteralPath (Join-Path $output $file)
            if ($signature.SignerCertificate.Thumbprint -ne $thumbprint) { throw "$file is not signed by $thumbprint" }
        }
        Get-ChildItem -LiteralPath $output | Select-Object Name, Length
    }
    if ($Lab) { Write-Warning 'Lab packages: signed with a two-day certificate. Do not release them.' }
} finally {
    if ($labCert) { Remove-Item -LiteralPath "Cert:/CurrentUser/My/$($labCert.Thumbprint)" }
}
