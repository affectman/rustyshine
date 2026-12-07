<#
.SYNOPSIS
The full lab cycle for one build, run on demand: a fresh install and an update from the last
release, each from its own checkpoint, with every check of Test-Lab.ps1.

.DESCRIPTION
  pwsh -File scripts/lab/Test-LabCycle.ps1 -Setup target/preview-x/Rustyshine-Setup.exe

Checkpoints (README.md here says how they were made):
  lab-clean          Windows with the lab user and tools, no Rustyshine
  lab-release-1.0.1  the same with the published Rustyshine 1.0.1

Each base gets its folder under target/lab/<time>/. The guest is left on the last base with
the build installed. The exit code is 0 only when every base passed.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Setup,
    [string[]]$Bases = @('lab-clean', 'lab-release-1.0.1')
)
$ErrorActionPreference = 'Stop'
$build = (Resolve-Path -LiteralPath $Setup).Path
$root = (New-Item -ItemType Directory -Force -Path (Join-Path $PSScriptRoot "../../target/lab/cycle-$(Get-Date -Format 'yyyyMMdd-HHmmss')")).FullName
$outcome = foreach ($base in $Bases) {
    Write-Host "######## $base" -ForegroundColor Cyan
    $timer = [Diagnostics.Stopwatch]::StartNew()
    # The run's own output goes to the screen; only the verdict below is collected.
    & pwsh -NoProfile -File (Join-Path $PSScriptRoot 'Test-Lab.ps1') -Checkpoint $base -Setup $build -Output (Join-Path $root $base) | Out-Host
    [pscustomobject]@{ Base = $base; Passed = $LASTEXITCODE -eq 0; Minutes = [math]::Round($timer.Elapsed.TotalMinutes, 1) }
}
$outcome | ConvertTo-Json | Set-Content -LiteralPath (Join-Path $root 'cycle.json') -Encoding utf8
$outcome | Format-Table -AutoSize | Out-Host
Write-Host "Reports: $root"
if ($outcome | Where-Object { -not $_.Passed }) { exit 1 }
