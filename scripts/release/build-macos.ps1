#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Sdk,
    [Parameter(Mandatory)][string]$Zig,
    [Parameter(Mandatory)][string]$Clang,
    [Parameter(Mandatory)][string]$CMake,
    [string]$Ninja = 'ninja',
    [string]$Cargo = 'cargo',
    [string]$Python = 'python',
    [string]$TargetDirectory,
    [string]$Bash,
    [string]$Rcodesign,
    [switch]$Package,
    [switch]$Offline,
    [switch]$CheckOnly
)

$ErrorActionPreference = 'Stop'
if (!$IsWindows) { throw 'Run this cross-build on Windows with PowerShell 7.' }

function Find-Tool([string]$Tool) {
    (Get-Command -Name $Tool -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
}

function Invoke-Tool([string]$Tool, [string[]]$Arguments) {
    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Tool exited with code $LASTEXITCODE" }
}

$root = (Resolve-Path "$PSScriptRoot/../..").Path
$sdkPath = (Resolve-Path -LiteralPath $Sdk).Path
foreach ($directory in @('System/Library/Frameworks', 'usr/lib', 'usr/include/c++/v1')) {
    if (!(Test-Path -LiteralPath (Join-Path $sdkPath $directory) -PathType Container)) {
        throw "The macOS SDK is missing $directory"
    }
}
$zigPath = Find-Tool $Zig
if (!(Test-Path -LiteralPath (Join-Path (Split-Path $zigPath) 'lib/std/std.zig') -PathType Leaf)) {
    throw 'Zig is missing lib/std/std.zig. Provide a complete Zig distribution.'
}
$clangPath = Find-Tool $Clang
$cmakePath = Find-Tool $CMake
$ninjaPath = Find-Tool $Ninja
$cargoPath = Find-Tool $Cargo
$pythonPath = Find-Tool $Python

$toolPaths = @((Split-Path $clangPath), (Split-Path $cmakePath), (Split-Path $ninjaPath), (Split-Path $cargoPath))
if ($Package) {
    if (!$Bash -or !$Rcodesign) { throw '-Package requires -Bash (Git for Windows) and -Rcodesign.' }
    $bashPath = Find-Tool $Bash
    $rcodesignPath = Find-Tool $Rcodesign
    if ((Split-Path $rcodesignPath -Leaf) -ine 'rcodesign.exe') {
        throw '-Rcodesign must point to rcodesign.exe.'
    }
    $toolPaths += Split-Path $rcodesignPath
}
if (!$TargetDirectory) { $TargetDirectory = Join-Path $root 'target/cross-macos' }
$targetPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($TargetDirectory)
if ($Package -and (Test-Path -LiteralPath (Join-Path $targetPath 'package/Rustyshine-macos-arm64.zip'))) {
    throw "The output archive already exists under $targetPath/package"
}
if ($CheckOnly) { return }

$environment = [ordered]@{
    Path = ($toolPaths + $env:Path) -join [IO.Path]::PathSeparator
    SDKROOT = $sdkPath
    MACOSX_DEPLOYMENT_TARGET = '13.0'
    RUSTYSHINE_RELEASE_ZIG = $zigPath
    RUSTYSHINE_RELEASE_CLANG = $clangPath
    RUSTYSHINE_RELEASE_PYTHON = $pythonPath
    CC_aarch64_apple_darwin = Join-Path $PSScriptRoot 'zig-cc.cmd'
    CXX_aarch64_apple_darwin = Join-Path $PSScriptRoot 'zig-cxx.cmd'
    AR_aarch64_apple_darwin = Join-Path $PSScriptRoot 'zig-ar.cmd'
    RANLIB_aarch64_apple_darwin = Join-Path $PSScriptRoot 'zig-ranlib.cmd'
    CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER = Join-Path $PSScriptRoot 'clang-lld.cmd'
    CARGO_TARGET_DIR = $targetPath.Replace('\', '/')
    CMAKE_aarch64_apple_darwin = $cmakePath
    CMAKE_TOOLCHAIN_FILE_aarch64_apple_darwin = Join-Path $PSScriptRoot 'macos-toolchain.cmake'
    CMAKE_GENERATOR = 'Ninja'
    CMAKE_POLICY_VERSION_MINIMUM = '3.5'
    PYTHON = $pythonPath.Replace('\', '/')
}
if ($Offline) { $environment.CARGO_NET_OFFLINE = 'true' }

$previous = @{}
Push-Location -LiteralPath $root
try {
    foreach ($name in $environment.Keys) {
        $previous[$name] = [Environment]::GetEnvironmentVariable($name, 'Process')
        [Environment]::SetEnvironmentVariable($name, $environment[$name], 'Process')
    }
    Invoke-Tool $cargoPath @('build', '--release', '--locked', '--target', 'aarch64-apple-darwin')
    $binary = Join-Path $targetPath 'aarch64-apple-darwin/release/rustyshine'
    if (!(Test-Path -LiteralPath $binary -PathType Leaf)) { throw "Missing macOS binary: $binary" }
    if ($Package) {
        Invoke-Tool $bashPath @('scripts/package-macos.sh', $binary.Replace('\', '/'))
    } else {
        Write-Output $binary
    }
} finally {
    foreach ($name in $previous.Keys) {
        [Environment]::SetEnvironmentVariable($name, $previous[$name], 'Process')
    }
    Pop-Location
}
