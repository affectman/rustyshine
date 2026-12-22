<#
.SYNOPSIS
manifest.json and SHA256SUMS for a release folder, in the format of the releases since 1.4.0.

.DESCRIPTION
The folder holds windows/, macos/ and linux/ with the four packages. The drivers in the
Windows ZIP must be signed by the certificate committed in drivers/vdisplay; the signer is
checked, not the trust of the machine that runs this, which on a CI runner does not know it.

    pwsh -File scripts/release/manifest.ps1 -Release target/release-1.9.0 -Tag v1.9.0 -Commit <sha>
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Release,
    [Parameter(Mandatory)][string]$Tag,
    [Parameter(Mandatory)][string]$Commit,
    [switch]$Prerelease,
    # Where the packages were built: 'local' (the owner's machine) or 'github-actions'.
    [ValidateSet('local', 'github-actions')][string]$BuiltBy = 'local'
)
$ErrorActionPreference = 'Stop'
$root = Split-Path (Split-Path $PSScriptRoot -Parent) -Parent
Add-Type -AssemblyName System.IO.Compression.FileSystem
$Release = (Resolve-Path -LiteralPath $Release).Path

$files = [ordered]@{
    'Rustyshine-windows-x64.zip'  = Join-Path $Release 'windows/Rustyshine-windows-x64.zip'
    'Rustyshine-Setup.exe'        = Join-Path $Release 'windows/Rustyshine-Setup.exe'
    'Rustyshine-macos-arm64.zip'  = Join-Path $Release 'macos/Rustyshine-macos-arm64.zip'
    'Rustyshine-linux-x64.tar.gz' = Join-Path $Release 'linux/Rustyshine-linux-x64.tar.gz'
}
$sha = [ordered]@{}
$artifacts = [ordered]@{}
foreach ($name in $files.Keys) {
    $path = $files[$name]
    if (!(Test-Path -LiteralPath $path)) { throw "Missing $path" }
    $sha[$name] = (Get-FileHash -LiteralPath $path -Algorithm SHA256).Hash.ToLower()
    $entry = [ordered]@{ bytes = (Get-Item -LiteralPath $path).Length }
    if ($name.EndsWith('.zip')) {
        $zip = [IO.Compression.ZipFile]::OpenRead($path)
        try { $entry.files = @($zip.Entries | Where-Object { -not $_.FullName.EndsWith('/') }).Count } finally { $zip.Dispose() }
    } elseif ($name.EndsWith('.tar.gz')) {
        # GNU tar from Git for Windows takes "D:" for a remote host; the Windows one does not.
        $tar = if ($IsWindows) { Join-Path $env:SystemRoot 'System32/tar.exe' } else { 'tar' }
        $entry.files = @(& $tar -tvzf $path | Where-Object { $_ -like '-*' }).Count
    }
    $artifacts[$name] = $entry
}

$publisher = (Get-FileHash -LiteralPath (Join-Path $root 'drivers/vdisplay/rustyshine-driver.cer') -Algorithm SHA1).Hash
$work = Join-Path ([IO.Path]::GetTempPath()) "rustyshine-manifest-$PID"
New-Item -ItemType Directory -Force $work | Out-Null
try {
    $zip = [IO.Compression.ZipFile]::OpenRead($files['Rustyshine-windows-x64.zip'])
    try {
        foreach ($e in $zip.Entries) {
            if ($e.FullName -eq 'Rustyshine/rustyshine.exe' -or $e.FullName -like 'Rustyshine/drivers/*') {
                $target = Join-Path $work $e.FullName
                New-Item -ItemType Directory -Force (Split-Path $target) | Out-Null
                [IO.Compression.ZipFileExtensions]::ExtractToFile($e, $target, $true)
            }
        }
    } finally { $zip.Dispose() }
    $exeSha = (Get-FileHash (Join-Path $work 'Rustyshine/rustyshine.exe') -Algorithm SHA256).Hash.ToLower()
    function Get-Driver($folder, $inf, $cat, $name) {
        $path = Join-Path $work "Rustyshine/drivers/$folder"
        if (!(Test-Path -LiteralPath (Join-Path $path $inf))) { throw "The Windows ZIP has no $folder driver: a release needs it" }
        $text = Get-Content (Join-Path $path $inf) -Raw
        if ($text -notmatch 'DriverVer\s*=\s*[^,]+,\s*([0-9.]+)') { throw "No DriverVer in $inf" }
        $signer = (Get-AuthenticodeSignature (Join-Path $path $cat)).SignerCertificate
        if (!$signer -or $signer.Thumbprint -ne $publisher) { throw "$cat is not signed by the committed certificate $publisher" }
        [ordered]@{
            name = $name
            version = $Matches[1]
            signer = $signer.Subject
            thumbprint = $signer.Thumbprint
        }
    }
    $display = Get-Driver 'vdisplay' 'RustyshineVDisplay.inf' 'RustyshineVDisplay.cat' 'Rustyshine Virtual Display'
    $gamepad = Get-Driver 'vgamepad' 'RustyshineGamepad.inf' 'RustyshineGamepad.cat' 'Rustyshine Gamepad'
} finally {
    Remove-Item -Recurse -Force $work
}

$built = if ($BuiltBy -eq 'github-actions') {
    [ordered]@{
        windows = 'GitHub Actions windows-2025, scripts/package.ps1 with the signed driver packages of the previous release (scripts/release/reuse-drivers.ps1)'
        macos = 'GitHub Actions macos-15, scripts/package-macos.sh, ad hoc signature'
        linux = 'GitHub Actions ubuntu-24.04, scripts/package-linux.sh'
    }
} else {
    [ordered]@{
        windows = 'local, signed driver packages from scripts/build-drivers.ps1 (WDK, DigiCert timestamp) and scripts/package.ps1, setup signed with the release key'
        macos = 'local cross-build, scripts/release/build-macos.ps1 (SDK 14.5, Zig 0.14.1, LLVM lld), ad hoc signature with rcodesign 0.29.0'
        linux = 'scripts/release/build-linux.ps1 in rustyshine-builder:local (scripts/release/linux-builder.Dockerfile, Ubuntu 24.04)'
    }
}
$manifest = [ordered]@{
    tag = $Tag
    commit = $Commit
    prerelease = [bool]$Prerelease
    sha256 = $sha
    artifacts = $artifacts
    windows_exe_sha256 = $exeSha
    windows_nvenc_nv12_default = 'video-processor'
    windows_display_driver = $display
    windows_gamepad_driver = $gamepad
    built = $built
}
$manifest | ConvertTo-Json -Depth 5 | Set-Content -Encoding utf8NoBOM (Join-Path $Release 'manifest.json')
$sums = foreach ($name in $files.Keys) { "{0}  {1}" -f $sha[$name], $name }
# `sha256sum -c` takes a carriage return for a part of the file's name.
[IO.File]::WriteAllText((Join-Path $Release 'SHA256SUMS'), ($sums -join "`n") + "`n")
Get-Content (Join-Path $Release 'manifest.json')
