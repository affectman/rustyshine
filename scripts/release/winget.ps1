<#
.SYNOPSIS
Write the winget manifests of a published release, for a pull request to microsoft/winget-pkgs.

.DESCRIPTION
winget installs Rustyshine-Setup.exe with `setup install`, which runs without a window when
it has administrator rights, and removes it with the QuietUninstallString that Setup writes.
The script reads the SHA-256 of the installer from the release's SHA256SUMS (or takes it from
-Sha256), writes the three manifests to target/winget/<version>/ and checks them with
`winget validate` when winget is there. It publishes nothing: the pull request to
microsoft/winget-pkgs is the maintainer's to open.

An installed host registers itself in Windows as `<version>+<commit>` (1.10.0+699b822), which
is what `winget list` shows. The manifest names that string as the DisplayVersion of the
package version, so winget knows the installed host for the release it is. The commit comes
from the release's manifest.json (or from -Commit).

.EXAMPLE
pwsh -File scripts/release/winget.ps1 -Version 1.9.0
#>
param(
    [Parameter(Mandatory)][ValidatePattern('^\d+\.\d+\.\d+$')][string]$Version,
    [ValidatePattern('^[0-9a-fA-F]{64}$')][string]$Sha256,
    [ValidatePattern('^[0-9a-fA-F]{7,40}$')][string]$Commit,
    [string]$ReleaseDate,
    [string]$OutDir
)
$ErrorActionPreference = 'Stop'
$root = Resolve-Path "$PSScriptRoot/../.."
$id = 'Affectman.Rustyshine'
$tag = "v$Version"
$release = "https://github.com/affectman/rustyshine/releases/download/$tag"
$installer = "$release/Rustyshine-Setup.exe"
$schema = '1.10.0'

if (-not $Sha256) {
    $sums = (Invoke-WebRequest -Uri "$release/SHA256SUMS" -UseBasicParsing).Content
    if ($sums -is [byte[]]) { $sums = [Text.Encoding]::UTF8.GetString($sums) }
    $line = $sums -split "`n" | Where-Object { $_ -match '^\s*([0-9a-fA-F]{64})\s+\*?Rustyshine-Setup\.exe\s*$' } | Select-Object -First 1
    if (-not $line) { throw "SHA256SUMS of $tag does not name Rustyshine-Setup.exe" }
    $Sha256 = ($line -replace '^\s*([0-9a-fA-F]{64}).*$', '$1')
}
if (-not $Commit) {
    $manifest = (Invoke-WebRequest -Uri "$release/manifest.json" -UseBasicParsing).Content
    if ($manifest -is [byte[]]) { $manifest = [Text.Encoding]::UTF8.GetString($manifest) }
    $Commit = ($manifest | ConvertFrom-Json).commit
    if ($Commit -notmatch '^[0-9a-fA-F]{7,40}$') { throw "manifest.json of $tag names no commit" }
}
# build.rs labels a build with `git rev-parse --short=7`.
$display = "$Version+$($Commit.Substring(0, 7).ToLowerInvariant())"
if (-not $ReleaseDate) {
    $ReleaseDate = (Get-Date).ToString('yyyy-MM-dd')
}
if (-not $OutDir) { $OutDir = Join-Path $root "target/winget/$Version" }
New-Item -ItemType Directory -Force $OutDir | Out-Null

$header = "# Created by scripts/release/winget.ps1`n"
$files = @{
    "$id.yaml" = @"
${header}# yaml-language-server: `$schema=https://aka.ms/winget-manifest.version.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
DefaultLocale: en-US
ManifestType: version
ManifestVersion: $schema
"@
    "$id.installer.yaml" = @"
${header}# yaml-language-server: `$schema=https://aka.ms/winget-manifest.installer.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
InstallerType: exe
Scope: machine
InstallModes:
  - silent
  - silentWithProgress
InstallerSwitches:
  Silent: setup install
  SilentWithProgress: setup install
ElevationRequirement: elevationRequired
UpgradeBehavior: install
ReleaseDate: $ReleaseDate
AppsAndFeaturesEntries:
  - DisplayName: Rustyshine
    Publisher: Rustyshine
    DisplayVersion: $display
    ProductCode: Rustyshine
Installers:
  - Architecture: x64
    InstallerUrl: $installer
    InstallerSha256: $($Sha256.ToUpperInvariant())
ManifestType: installer
ManifestVersion: $schema
"@
    "$id.locale.en-US.yaml" = @"
${header}# yaml-language-server: `$schema=https://aka.ms/winget-manifest.defaultLocale.$schema.schema.json
PackageIdentifier: $id
PackageVersion: $Version
PackageLocale: en-US
Publisher: affectman
PublisherUrl: https://github.com/affectman
PublisherSupportUrl: https://github.com/affectman/rustyshine/issues
PackageName: Rustyshine
PackageUrl: https://affectman.github.io/rustyshine/
License: GPL-3.0-only
LicenseUrl: https://github.com/affectman/rustyshine/blob/main/LICENSE
ShortDescription: Stream the desktop, games and sound of a Windows PC to Moonlight and Rustylight.
Description: |-
  Rustyshine is a GameStream host. It streams the desktop, games and system sound of a Windows
  computer to Moonlight and Rustylight, with a virtual display in the client's mode, its own
  gamepad driver, the Windows sign-in screen and a control panel in six languages.
Tags:
  - game-streaming
  - gamestream
  - moonlight
  - nvenc
  - remote-desktop
ReleaseNotesUrl: https://github.com/affectman/rustyshine/releases/tag/$tag
Documentations:
  - DocumentLabel: Documentation
    DocumentUrl: https://affectman.github.io/rustyshine/en/
ManifestType: defaultLocale
ManifestVersion: $schema
"@
}
foreach ($name in $files.Keys) {
    $text = $files[$name] -replace "`r`n", "`n"
    [IO.File]::WriteAllText((Join-Path $OutDir $name), $text, [Text.UTF8Encoding]::new($false))
}
Write-Host "Manifests of $id $Version in $OutDir"

# A shell started with -NoProfile may not have WindowsApps on its PATH.
$winget = (Get-Command winget -ErrorAction SilentlyContinue).Source
if (-not $winget -and $env:LOCALAPPDATA) {
    $winget = Join-Path $env:LOCALAPPDATA 'Microsoft/WindowsApps/winget.exe'
    if (-not (Test-Path $winget)) { $winget = $null }
}
if ($winget) {
    & $winget validate --manifest $OutDir
    if ($LASTEXITCODE -ne 0) { throw "winget validate failed ($LASTEXITCODE)" }
} else {
    Write-Host 'winget is not installed here; the manifests are not validated.'
}
