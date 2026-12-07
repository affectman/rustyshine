<#
.SYNOPSIS
Runs the cargo-fuzz targets for the parsers that read untrusted network input.

.DESCRIPTION
Needs the nightly toolchain and cargo-fuzz:
    rustup toolchain install nightly --profile minimal
    cargo install cargo-fuzz --locked
On Windows the targets link the MSVC AddressSanitizer runtime. The script finds
clang_rt.asan_dynamic-x86_64.dll through vswhere and puts it on PATH.

Each target runs for -Seconds. A crash stops the script; the input that caused it
is saved in fuzz/artifacts/<target>/. Reproduce it with
    cargo +nightly fuzz run <target> fuzz/artifacts/<target>/<file>

.EXAMPLE
./scripts/fuzz.ps1                      # every target for a minute
./scripts/fuzz.ps1 -Target enet -Seconds 600
#>
param(
    [ValidateSet('http_request', 'sdp', 'rtsp_envelope', 'control', 'extensions', 'enet',
        'pairing_fields', 'launch_fields', 'pointer_refresh')]
    [string[]]$Target = @('http_request', 'sdp', 'rtsp_envelope', 'control', 'extensions', 'enet',
        'pairing_fields', 'launch_fields', 'pointer_refresh'),
    [int]$Seconds = 60
)
$ErrorActionPreference = 'Stop'
$root = Split-Path $PSScriptRoot

if ($IsWindows -or $env:OS -eq 'Windows_NT') {
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    # -requires skips other products that share the installer, such as SQL Server Management Studio.
    $asan = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC/Tools/MSVC/**/bin/Hostx64/x64/clang_rt.asan_dynamic-x86_64.dll' |
        Sort-Object -Descending | Select-Object -First 1
    if (!$asan) { throw 'Cannot find the MSVC AddressSanitizer runtime. Install the C++ AddressSanitizer component.' }
    $env:PATH = "$(Split-Path $asan);$env:PATH"
}

Push-Location $root
try {
    foreach ($name in $Target) {
        $corpus = "fuzz/corpus/$name"
        New-Item -ItemType Directory -Force $corpus | Out-Null
        $dirs = @($corpus)
        if (Test-Path "fuzz/seeds/$name") { $dirs += "fuzz/seeds/$name" }
        Write-Host "== $name, $Seconds s"
        cargo +nightly fuzz run $name @dirs -- "-max_total_time=$Seconds"
        if ($LASTEXITCODE) { throw "$name found a crash, see fuzz/artifacts/$name" }
    }
} finally {
    Pop-Location
}
