#!/usr/bin/env pwsh
# Sets the host's version:
#
#   pwsh -File scripts/release/bump-version.ps1 1.9.0
#
# The version lives in [package] of Cargo.toml only: build.rs puts it into the executable's
# version resource and the installer, package.ps1 and release.yml name the packages after it,
# and the update check compares it with the releases. The protocol and driver crates keep
# their own versions. Rustylight's scripts/release/bump-version.ps1 does the same for the
# client, and its -HostTag moves the client's interop run to this release.
param(
    [Parameter(Mandatory, Position = 0)]
    [ValidatePattern('^\d+\.\d+\.\d+$')]
    [string]$Version
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '../..')).Path
$manifest = Join-Path $repo 'Cargo.toml'
$text = [System.IO.File]::ReadAllText($manifest)
$regex = [regex]::new('(?s)(\[package\]\s*\r?\nname = "rustyshine"\s*\r?\nversion = ")[^"]+(")')
if ($regex.Matches($text).Count -ne 1) { throw 'Cargo.toml: no [package] version of rustyshine' }
[System.IO.File]::WriteAllText($manifest, $regex.Replace($text, "`${1}$Version`${2}"), [System.Text.UTF8Encoding]::new($false))
Push-Location $repo
try {
    cargo update --package rustyshine --offline
    if ($LASTEXITCODE) { throw "cargo update failed with exit code $LASTEXITCODE" }
} finally {
    Pop-Location
}
Write-Host "Rustyshine $Version"
