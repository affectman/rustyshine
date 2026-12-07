#Requires -Version 7.0
# Lint and test the macOS and Linux hosts from Windows, where their code is not compiled.
#
#   pwsh -File scripts/check-cross.ps1 -MacKit $env:TEMP/rustyshine-mac-compile
#   pwsh -File scripts/check-cross.ps1 -LinuxImage rustyshine-builder:local
#
# The macOS kit holds MacOSX14.5.sdk and py/ziglang/zig.exe; Clang, CMake and Ninja come from
# Visual Studio (see scripts/release/README.md). The Linux image needs Rust with clippy, a C/C++
# toolchain, CMake and Python 3. macOS is linted only: its tests need a Mac.
[CmdletBinding()]
param(
    [string]$MacKit,
    [string]$LinuxImage,
    # Name of the Docker volume that keeps the Linux build between runs.
    [string]$LinuxCache = 'rustyshine-cross-linux'
)
$ErrorActionPreference = 'Stop'
$repo = (Resolve-Path (Join-Path $PSScriptRoot '..')).Path
Set-Location -LiteralPath $repo
if (-not $MacKit -and -not $LinuxImage) { throw 'Pass -MacKit <folder>, -LinuxImage <image> or both.' }

function Invoke-Tool([string]$Tool, [string[]]$Arguments) {
    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Tool exited with code $LASTEXITCODE" }
}

if ($MacKit) {
    . (Join-Path $PSScriptRoot 'env.ps1') *> $null
    $kit = (Resolve-Path -LiteralPath $MacKit).Path
    $release = Join-Path $PSScriptRoot 'release'
    $vswhere = Join-Path ${env:ProgramFiles(x86)} 'Microsoft Visual Studio/Installer/vswhere.exe'
    $clang = & $vswhere -latest -products '*' -requires Microsoft.VisualStudio.Component.VC.Tools.x86.x64 -find 'VC/Tools/Llvm/x64/bin/clang.exe' | Select-Object -First 1
    if (-not $clang) { throw 'Cannot find the LLVM Clang of Visual Studio.' }
    $cmake = (Get-Command cmake -CommandType Application | Select-Object -First 1).Source
    $python = (Get-Command python -CommandType Application | Select-Object -First 1).Source
    $environment = [ordered]@{
        Path = "$(Split-Path $clang);$env:Path"
        SDKROOT = Join-Path $kit 'MacOSX14.5.sdk'
        MACOSX_DEPLOYMENT_TARGET = '13.0'
        RUSTYSHINE_RELEASE_ZIG = Join-Path $kit 'py/ziglang/zig.exe'
        RUSTYSHINE_RELEASE_CLANG = $clang
        RUSTYSHINE_RELEASE_PYTHON = $python
        CC_aarch64_apple_darwin = Join-Path $release 'zig-cc.cmd'
        CXX_aarch64_apple_darwin = Join-Path $release 'zig-cxx.cmd'
        AR_aarch64_apple_darwin = Join-Path $release 'zig-ar.cmd'
        RANLIB_aarch64_apple_darwin = Join-Path $release 'zig-ranlib.cmd'
        CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER = Join-Path $release 'clang-lld.cmd'
        CARGO_TARGET_DIR = (Join-Path $repo 'target/cross-macos').Replace('\', '/')
        CMAKE_aarch64_apple_darwin = $cmake
        CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin = Join-Path $release 'macos-toolchain.cmake'
        CMAKE_GENERATOR = 'Ninja'
        CMAKE_POLICY_VERSION_MINIMUM = '3.5'
        PYTHON = $python.Replace('\', '/')
    }
    foreach ($name in @('SDKROOT', 'RUSTYSHINE_RELEASE_ZIG')) {
        if (-not (Test-Path -LiteralPath $environment[$name])) { throw "The macOS kit is missing $($environment[$name])" }
    }
    $previous = @{}
    try {
        foreach ($name in $environment.Keys) {
            $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
            [Environment]::SetEnvironmentVariable($name, $environment[$name], 'Process')
        }
        Write-Host '==> macOS: cargo clippy' -ForegroundColor Cyan
        Invoke-Tool cargo @('clippy', '--workspace', '--all-targets', '--locked', '--target', 'aarch64-apple-darwin', '--', '-D', 'warnings')
    } finally {
        foreach ($name in $previous.Keys) {
            [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process')
        }
    }
}

if ($LinuxImage) {
    if ($LinuxImage -notmatch '^[a-zA-Z0-9][a-zA-Z0-9_.:/@-]*$') { throw 'Unexpected image name.' }
    # The sources are mounted read-only and copied inside: the container never writes to the checkout.
    $script = @'
set -euo pipefail
rm -rf /work/src && mkdir -p /work/src
cd /src
tar --exclude=./target --exclude=./.git --exclude=./ui/node_modules --exclude=./fuzz/target -cf - . | tar -xf - -C /work/src
cd /work/src
# The panel was built on the host; keep build.rs from asking for npm.
find ui/dist -type f -exec touch {} +
export CARGO_TARGET_DIR=/work/target
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
'@
    Write-Host '==> Linux: cargo clippy and cargo test in a container' -ForegroundColor Cyan
    Invoke-Tool docker @(
        'run', '--rm', '--pull=never', '--platform=linux/amd64',
        '--mount', "type=bind,source=$repo,target=/src,readonly",
        '--mount', "type=volume,source=$LinuxCache,target=/work",
        '--entrypoint', '/bin/bash', $LinuxImage, '-c', $script.Replace("`r`n", "`n")
    )
}
Write-Host 'Cross checks passed.' -ForegroundColor Green
