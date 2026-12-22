[CmdletBinding()]
param(
    [string]$OutputDirectory = 'target/package',
    # A DPAPI-sealed release key from `rustyshine setup keygen`. A signed setup lets
    # the installed service update itself without UAC. Without the key the setup is
    # unsigned and updates ask for administrator rights.
    [string]$SigningKey = (Join-Path $env:APPDATA 'Rustyshine-release\release-key.dpapi'),
    # The signed driver packages from build-drivers.ps1.
    [string]$DriverPackage = 'target/vdisplay/package',
    [string]$GamepadPackage = 'target/vgamepad/package',
    # Only for CI, which has neither the WDK nor the publisher key: Setup then
    # reports the missing driver in its receipt. Never for a release.
    [switch]$WithoutDriver
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot -Parent
Add-Type -AssemblyName System.IO.Compression.FileSystem

function Add-ReleaseFile($archive, $path, $entry) {
    $source = (Resolve-Path -LiteralPath $path).Path
    [IO.Compression.ZipFileExtensions]::CreateEntryFromFile(
        $archive, $source, "Rustyshine/$entry", [IO.Compression.CompressionLevel]::Optimal
    ) | Out-Null
}

# Panic messages and debug records name source files. By their full paths they would carry the
# account name of whoever builds: the cache of Cargo and the toolchain lie in the user's folder.
# The path of the checkout is part of the flags, so a target folder shared by several worktrees
# never hands this build a crate compiled in another one.
$cargoHome = if ($env:CARGO_HOME) { $env:CARGO_HOME } else { Join-Path $env:USERPROFILE '.cargo' }
$sysroot = (rustc --print sysroot).Trim()
if ($LASTEXITCODE) { throw 'rustc is not available' }
$remap = @{ [IO.Path]::GetFullPath($cargoHome) = 'cargo'; $sysroot = 'rust'; $root = 'rustyshine' }
# Added to the flags of .cargo/config.toml. RUSTFLAGS would take their place, and with them the
# static C runtime.
$flags = "target.x86_64-pc-windows-msvc.rustflags=[$(($remap.GetEnumerator() | ForEach-Object { "'--remap-path-prefix=$($_.Key)=$($_.Value)'" }) -join ', ')]"
# The same for the C and C++ code of the crates: `cl` takes options from this variable. aws-lc is
# compiled by the short names of its folders.
$cl = $env:CL
$short = (New-Object -ComObject Scripting.FileSystemObject).GetFolder([IO.Path]::GetFullPath($cargoHome)).ShortPath
$trim = @([IO.Path]::GetFullPath($cargoHome), $short) | Select-Object -Unique | ForEach-Object { "/d1trimfile:`"$_\\`"" }

Push-Location $root
try {
    $env:CL = (@($cl) + $trim | Where-Object { $_ }) -join ' '
    $executables = @(cargo build --config $flags --locked --release --package rustyshine --bin rustyshine --message-format=json-render-diagnostics | ForEach-Object {
        $message = ConvertFrom-Json -InputObject $_
        if ($message.reason -eq 'compiler-artifact' -and $message.target.name -ceq 'rustyshine' -and
            $message.target.kind -contains 'bin' -and $message.executable) {
            $message.executable
        }
    })
    if ($LASTEXITCODE) { throw 'Release build failed' }
    if ($executables.Count -ne 1) { throw 'Expected one rustyshine executable from Cargo' }
    $executable = $executables[0]
    $text = [Text.Encoding]::Latin1.GetString([IO.File]::ReadAllBytes($executable))
    foreach ($folder in @($env:USERPROFILE, $env:USERPROFILE.Replace('\', '/'))) {
        if ($text.Contains($folder, [StringComparison]::OrdinalIgnoreCase)) {
            throw "The executable names the folder of this account ($folder)"
        }
    }
    if ($text.Contains('VCRUNTIME140.dll', [StringComparison]::OrdinalIgnoreCase)) {
        throw 'The executable needs the Visual C++ runtime: .cargo/config.toml was not applied'
    }
    $builtHash = (Get-FileHash -LiteralPath $executable -Algorithm SHA256).Hash
    $metadata = cargo metadata --locked --format-version 1 --filter-platform x86_64-pc-windows-msvc | ConvertFrom-Json
    if ($LASTEXITCODE) { throw 'Dependency inventory failed' }

    $dist = (New-Item -ItemType Directory -Force $OutputDirectory).FullName
    $zip = Join-Path $dist 'Rustyshine-windows-x64.zip'
    $candidate = Join-Path $dist ([guid]::NewGuid().ToString('N') + '.zip')
    $archive = [IO.Compression.ZipFile]::Open($candidate, [IO.Compression.ZipArchiveMode]::Create)
    try {
        Add-ReleaseFile $archive $executable 'rustyshine.exe'
        Add-ReleaseFile $archive 'README.md' 'README.md'
        Add-ReleaseFile $archive 'docs/images/hero.png' 'docs/images/hero.png'
        Add-ReleaseFile $archive 'LICENSE' 'LICENSE'
        Add-ReleaseFile $archive 'docs/THIRD-PARTY.md' 'docs/THIRD-PARTY.md'
        Add-ReleaseFile $archive 'scripts/ConsoleService.ps1' 'ConsoleService.ps1'
        Add-ReleaseFile $archive 'scripts/Startup.ps1' 'Startup.ps1'

        Add-ReleaseFile $archive 'scripts/Measure-Lan.ps1' 'Measure-Lan.ps1'
        Add-ReleaseFile $archive 'scripts/moonlight_report.py' 'moonlight_report.py'
        Add-ReleaseFile $archive 'scripts/Measure-Input.ps1' 'Measure-Input.ps1'
        if (!$WithoutDriver) {
            # The four files per driver that setup/driver.rs installs.
            $packages = @(
                @{ Source = $DriverPackage; Target = 'vdisplay'; Files = 'RustyshineVDisplay.inf','RustyshineVDisplay.cat','rustyshine_vdisplay.dll' },
                @{ Source = $GamepadPackage; Target = 'vgamepad'; Files = 'RustyshineGamepad.inf','RustyshineGamepad.cat','rustyshine_vgamepad.dll' }
            )
            foreach ($package in $packages) {
                foreach ($file in @($package.Files) + 'rustyshine-driver.cer') {
                    $path = Join-Path $package.Source $file
                    if (!(Test-Path -LiteralPath $path)) { throw "Missing $path. Run scripts/build-drivers.ps1 first." }
                    Add-ReleaseFile $archive $path "drivers/$($package.Target)/$file"
                }
            }
        }

        foreach ($sdk in 'amf','vpl') {
            Add-ReleaseFile $archive "src/platform/windows/native/sdk/$sdk/LICENSE" "licenses/$sdk-LICENSE.txt"
        }
        $notice = $archive.CreateEntry('Rustyshine/licenses/NVIDIA-header.txt')
        $writer = [IO.StreamWriter]::new($notice.Open())
        try {
            Get-Content 'src/platform/windows/native/nvEncodeAPI.h' -TotalCount 26 | ForEach-Object { $writer.WriteLine($_) }
        } finally { $writer.Dispose() }
        foreach ($pkg in $metadata.packages | Where-Object source) {
            $crateDir = Split-Path $pkg.manifest_path -Parent
            $notices = Get-ChildItem -LiteralPath $crateDir -File | Where-Object Name -match '^(LICENSE|COPYING|NOTICE|COPYRIGHT)'
            foreach ($file in $notices) {
                Add-ReleaseFile $archive $file.FullName "licenses/$($pkg.name)-$($pkg.version)/$($file.Name)"
            }
            if ($pkg.name -eq 'opusic-sys') {
                $opusLicense = Get-ChildItem $crateDir -Recurse -Filter COPYING | Select-Object -First 1
                if (!$opusLicense) { throw 'Missing bundled Opus license' }
                Add-ReleaseFile $archive $opusLicense.FullName 'licenses/libopus-COPYING.txt'
            }
        }
    } finally { $archive.Dispose() }
    $archive = [IO.Compression.ZipFile]::OpenRead($candidate)
    try {
        $entry = $archive.GetEntry('Rustyshine/rustyshine.exe').Open()
        try { $packagedHash = (Get-FileHash -InputStream $entry -Algorithm SHA256).Hash }
        finally { $entry.Dispose() }
        if ($packagedHash -ne $builtHash) { throw 'Packaged executable differs from the Cargo build' }
    } finally { $archive.Dispose() }
    Move-Item -LiteralPath $candidate -Destination $zip -Force
    # Rustyshine-Setup.exe is rustyshine.exe with the package appended. See
    # src/platform/windows/setup/payload.rs for the format.
    $setup = Join-Path $dist 'Rustyshine-Setup.exe'
    $payloadPath = Join-Path $dist 'setup-payload.bin'
    $sha = [Security.Cryptography.SHA256]::Create()
    $out = [IO.File]::Create($payloadPath)
    $writer = [IO.BinaryWriter]::new($out)
    $archive = [IO.Compression.ZipFile]::OpenRead($zip)
    try {
        $files = @($archive.Entries | Where-Object { $_.FullName -like 'Rustyshine/*' -and $_.Name })
        $writer.Write([Text.Encoding]::ASCII.GetBytes('RSPK0001'))
        $writer.Write([uint32]$files.Count)
        foreach ($file in $files) {
            $path = [Text.Encoding]::UTF8.GetBytes($file.FullName.Substring('Rustyshine/'.Length))
            $data = [IO.MemoryStream]::new()
            $stream = $file.Open()
            try { $stream.CopyTo($data) } finally { $stream.Dispose() }
            $bytes = $data.ToArray()
            $writer.Write([uint16]$path.Length)
            $writer.Write($path)
            $writer.Write([uint64]$bytes.Length)
            $writer.Write($sha.ComputeHash($bytes))
            $writer.Write($bytes)
        }
    } finally { $archive.Dispose(); $writer.Dispose() }
    $packArgs = @('setup', 'pack', '--payload', $payloadPath, '--out', $setup)
    if (Test-Path -LiteralPath $SigningKey) { $packArgs += @('--key', $SigningKey) }
    & $executable @packArgs
    if ($LASTEXITCODE) { throw 'Building the setup executable failed' }
    Remove-Item -LiteralPath $payloadPath
    & $setup setup verify
    if ($LASTEXITCODE) { throw 'The setup executable failed to read its own package' }
    Get-Item $zip, $setup | Select-Object FullName, Length
} finally {
    $env:CL = $cl
    if ($candidate -and (Test-Path -LiteralPath $candidate)) { Remove-Item -LiteralPath $candidate }
    Pop-Location
}

