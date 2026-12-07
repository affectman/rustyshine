#Requires -Version 7.0
[CmdletBinding()]
param(
    [Parameter(Mandatory)]
    [ValidatePattern('^[a-zA-Z0-9][a-zA-Z0-9_.:/@-]*$')]
    [string]$Image,
    [string]$OutputDirectory,
    [switch]$CheckOnly
)

$ErrorActionPreference = 'Stop'

function Invoke-Tool([string]$Tool, [string[]]$Arguments) {
    & $Tool @Arguments
    if ($LASTEXITCODE -ne 0) { throw "$Tool exited with code $LASTEXITCODE" }
}

$git = (Get-Command git -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$npmName = if ($IsWindows) { 'npm.cmd' } else { 'npm' }
$npm = (Get-Command $npmName -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$docker = (Get-Command docker -CommandType Application -ErrorAction Stop | Select-Object -First 1).Source
$root = (Resolve-Path "$PSScriptRoot/../..").Path
if (!$OutputDirectory) { $OutputDirectory = Join-Path $root 'target/package' }
$outputPath = $ExecutionContext.SessionState.Path.GetUnresolvedProviderPathFromPSPath($OutputDirectory)
$archiveName = 'Rustyshine-linux-x64.tar.gz'
$archive = Join-Path $outputPath $archiveName
if (Test-Path -LiteralPath $archive) { throw "The output archive already exists: $archive" }
if ($CheckOnly) { return }

$temp = (Resolve-Path ([IO.Path]::GetTempPath())).Path
$stageName = 'rustyshine-linux-' + [Guid]::NewGuid().ToString('N')
$stage = Join-Path $temp $stageName
if ($stage -match '[,"]') { throw 'Docker bind mounts require a temporary directory without commas or double quotes.' }
$null = New-Item -ItemType Directory -Path $stage
try {
    $inputPath = Join-Path $stage 'inputs'
    $resultPath = Join-Path $stage 'results'
    $checkout = Join-Path $stage 'source'
    $null = New-Item -ItemType Directory -Path $inputPath, $resultPath, $checkout
    $bundle = Join-Path $inputPath 'source.bundle'
    Invoke-Tool $git @('-C', $root, 'bundle', 'create', $bundle, 'HEAD')
    Invoke-Tool $git @('-C', $checkout, 'init', '--quiet')
    Invoke-Tool $git @('-C', $checkout, 'fetch', '--quiet', $bundle, 'HEAD')
    Invoke-Tool $git @('-C', $checkout, 'checkout', '--quiet', '--detach', 'FETCH_HEAD')

    Push-Location -LiteralPath (Join-Path $checkout 'ui')
    try {
        Invoke-Tool $npm @('ci', '--no-audit', '--no-fund')
        Invoke-Tool $npm @('run', 'build')
        Copy-Item -LiteralPath (Join-Path $checkout 'ui/dist') -Destination (Join-Path $inputPath 'panel-dist') -Recurse
    } finally {
        Pop-Location
    }
    $containerScript = Get-Content -LiteralPath "$PSScriptRoot/linux-in-container.sh" -Raw
    [IO.File]::WriteAllText(
        (Join-Path $inputPath 'linux-in-container.sh'),
        $containerScript.Replace("`r`n", "`n")
    )

    Invoke-Tool $docker @(
        'run', '--rm', '--pull=never', '--platform=linux/amd64',
        '--mount', "type=bind,source=$inputPath,target=/inputs,readonly",
        '--mount', "type=bind,source=$resultPath,target=/output",
        '--entrypoint', '/bin/bash', $Image, '/inputs/linux-in-container.sh'
    )

    $null = New-Item -ItemType Directory -Force -Path $outputPath
    [IO.File]::Copy((Join-Path $resultPath $archiveName), $archive, $false)
    Write-Output $archive
} finally {
    $resolved = (Resolve-Path -LiteralPath $stage).Path
    if ($resolved -ne (Join-Path $temp $stageName)) { throw "Unexpected build staging directory: $resolved" }
    Remove-Item -LiteralPath $resolved -Recurse -Force
}
