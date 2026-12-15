<#
.SYNOPSIS
The signed driver packages of an earlier release, for a release built where the driver
certificate is not: GitHub Actions has neither the WDK nor the publisher key.

.DESCRIPTION
Drivers are rebuilt and signed only when their code changes (scripts/build-drivers.ps1 on the
owner's machine); a release in between ships the packages of the one before. This script
takes them from that release's Windows ZIP and refuses them when:

- anything under drivers/ changed between that release's tag and HEAD: rebuild and sign them;
- a .cat or .dll is not signed by the certificate committed in drivers/vdisplay;
- a package's DriverVer differs from the INF in the repository.

The packages land in <OutputDirectory>/vdisplay and <OutputDirectory>/vgamepad, the layout
scripts/package.ps1 takes with -DriverPackage and -GamepadPackage.

    pwsh -File scripts/release/reuse-drivers.ps1                  # the latest release
    pwsh -File scripts/release/reuse-drivers.ps1 -FromTag v1.8.0
#>
[CmdletBinding()]
param(
    [string]$FromTag,
    [string]$Repository = 'affectman/rustyshine',
    [string]$OutputDirectory = 'target/drivers-reused'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
Add-Type -AssemblyName System.IO.Compression.FileSystem

$drivers = @(
    @{ Name = 'vdisplay'; Inf = 'RustyshineVDisplay.inf'; Files = 'RustyshineVDisplay.inf', 'RustyshineVDisplay.cat', 'rustyshine_vdisplay.dll', 'rustyshine-driver.cer' },
    @{ Name = 'vgamepad'; Inf = 'RustyshineGamepad.inf'; Files = 'RustyshineGamepad.inf', 'RustyshineGamepad.cat', 'rustyshine_vgamepad.dll', 'rustyshine-driver.cer' }
)

function Get-DriverVersion([string]$Inf) {
    $text = Get-Content -LiteralPath $Inf -Raw
    if ($text -notmatch 'DriverVer\s*=\s*[^,]+,\s*([0-9.]+)') { throw "No DriverVer in $Inf" }
    $Matches[1]
}

Push-Location $root
$work = Join-Path ([IO.Path]::GetTempPath()) "rustyshine-drivers-$PID-$([Guid]::NewGuid().ToString('N'))"
try {
    if (!$FromTag) {
        $FromTag = gh release view --repo $Repository --json tagName --jq .tagName
        if ($LASTEXITCODE -or !$FromTag) { throw "No latest release in $Repository" }
    }
    git rev-parse --verify --quiet "refs/tags/$FromTag^{commit}" | Out-Null
    if ($LASTEXITCODE) { throw "The tag $FromTag is not in this clone. Fetch tags (fetch-depth: 0 in CI)." }
    $changed = @(git diff --name-only "$FromTag" HEAD -- drivers)
    if ($LASTEXITCODE) { throw "git diff against $FromTag failed" }
    if ($changed) {
        throw "drivers/ changed since ${FromTag}: $($changed -join ', '). Rebuild and sign them with scripts/build-drivers.ps1."
    }

    # The publisher's certificate is committed; its SHA-1 is the thumbprint signtool used.
    $expected = (Get-FileHash -LiteralPath 'drivers/vdisplay/rustyshine-driver.cer' -Algorithm SHA1).Hash

    New-Item -ItemType Directory -Force $work | Out-Null
    gh release download $FromTag --repo $Repository --pattern 'Rustyshine-windows-x64.zip' --dir $work
    if ($LASTEXITCODE) { throw "Could not download the Windows ZIP of $FromTag" }
    $zip = [IO.Compression.ZipFile]::OpenRead((Join-Path $work 'Rustyshine-windows-x64.zip'))
    $output = (New-Item -ItemType Directory -Force $OutputDirectory).FullName
    try {
        foreach ($driver in $drivers) {
            $target = Join-Path $output $driver.Name
            if (Test-Path -LiteralPath $target) { Remove-Item -LiteralPath $target -Recurse -Force }
            New-Item -ItemType Directory -Force $target | Out-Null
            foreach ($file in $driver.Files) {
                $entry = $zip.GetEntry("Rustyshine/drivers/$($driver.Name)/$file")
                if (!$entry) { throw "$FromTag has no drivers/$($driver.Name)/$file" }
                [IO.Compression.ZipFileExtensions]::ExtractToFile($entry, (Join-Path $target $file), $true)
            }
            $cer = (Get-FileHash -LiteralPath (Join-Path $target 'rustyshine-driver.cer') -Algorithm SHA1).Hash
            if ($cer -ne $expected) { throw "$($driver.Name): the packaged certificate is $cer, the committed one $expected" }
            # The runner does not trust the publisher, so the status is not Valid there: the
            # signer is what counts.
            foreach ($file in $driver.Files | Where-Object { $_ -match '\.(cat|dll)$' }) {
                $signer = (Get-AuthenticodeSignature -LiteralPath (Join-Path $target $file)).SignerCertificate
                if (!$signer -or $signer.Thumbprint -ne $expected) {
                    throw "$($driver.Name)/$file is not signed by $expected"
                }
            }
            $packaged = Get-DriverVersion (Join-Path $target $driver.Inf)
            $source = Get-DriverVersion "drivers/$($driver.Name)/$($driver.Inf)"
            if ($packaged -ne $source) { throw "$($driver.Name): $FromTag has $packaged, the repository $source" }
            "$($driver.Name) $packaged from $FromTag, signed by $expected"
        }
    } finally { $zip.Dispose() }
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force -ErrorAction SilentlyContinue
    Pop-Location
}
