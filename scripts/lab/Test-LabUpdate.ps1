#!/usr/bin/env pwsh
<#
.SYNOPSIS
Update an installed release to a signed Setup without administrator rights, in the lab guest.

.DESCRIPTION
The path a release takes to the people who have the one before it: the owner double-clicks
the new Rustyshine-Setup.exe, it offers "Update", and the SYSTEM broker of the installed host
checks its signature and build number and installs it. No UAC prompt appears.

  pwsh -File scripts/lab/Test-LabUpdate.ps1 -Setup target/release-1.11.0/Rustyshine-Setup.exe
  pwsh -File scripts/lab/Test-LabUpdate.ps1 -Setup ... -Checkpoint lab-release-1.9.0

The guest is rolled back to a checkpoint that holds a published release: the one named, or
the newest lab-release-<version> the lab keeps (README.md here says how such a checkpoint
is made). The Setup is started there with the lab user's
filtered token, as a double-click starts it. The run fails when Setup offers "Install"
instead (the broker would not take the package: an unknown key, or a build that is not
newer), when Windows shows its UAC prompt, or when the version installed afterwards is not
the Setup's.

-StartupEntry runs the startup entry of the installed host in the middle of the update, as Windows
does when the update starts right after signing in, and has it hold its executable (UpdateProbe.ps1).

The guest is left with the build installed, ready for Test-Lab.ps1 without -Setup.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Setup,
    [string]$Checkpoint,
    # The guest already holds the release to update from: do not roll it back first.
    [switch]$KeepGuest,
    [switch]$StartupEntry,
    [string]$Output = (Join-Path $PSScriptRoot "../../target/lab/update-$(Get-Date -Format 'yyyyMMdd-HHmmss')")
)
$ErrorActionPreference = 'Stop'
Import-Module (Join-Path $PSScriptRoot 'LabHost.psm1') -Force
$out = (New-Item -ItemType Directory -Force -Path $Output).FullName
$build = (Resolve-Path -LiteralPath $Setup).Path
# What the package says about itself: its version as `1.10.0+699b822`, and whether it is
# signed. Every run of the executable also writes the first lines of its log to stderr.
function Get-Version($Lines) { "$($Lines | Where-Object { "$_" -match '^\d+\.\d+\.\d+\+\S+$' } | Select-Object -Last 1)".Trim() }
$expected = Get-Version (& $build setup version 2>$null)
$verified = "$(& $build setup verify 2>$null | Select-Object -Last 1)".Trim()
if (-not $expected) { throw "$build did not tell its version" }

if (-not $KeepGuest) {
    if (-not $Checkpoint) {
        $Checkpoint = Get-VMSnapshot -VMName (Get-LabVm).Name |
            Where-Object Name -match '^lab-release-\d+\.\d+\.\d+$' |
            Sort-Object { [version]($_.Name -replace '^lab-release-') } |
            Select-Object -Last 1 -ExpandProperty Name
        if (-not $Checkpoint) { throw 'The lab keeps no checkpoint of a release (lab-release-<version>).' }
    }
    Restore-LabCheckpoint -Name $Checkpoint
}
Wait-LabGuest -Desktop -TimeoutSeconds 300 | Out-Null
Install-LabTools
$before = Get-Version (Invoke-LabGuest "& `"`$env:ProgramFiles\Rustyshine\rustyshine.exe`" setup version")
Copy-ToLabGuest -Path $build -Destination 'C:\lab\builds\update'
$name = Split-Path -Leaf $build
$run = Invoke-LabSession "& 'C:\lab\tools\UpdateProbe.ps1' -Setup 'C:\lab\builds\update\$name' $(if ($StartupEntry) { ' -StartupEntry' })" -Limited -Visible -TimeoutSeconds 420 -PassThruExitCode
$probe = $run.Output | Where-Object { $_ -like '{*' } | Select-Object -Last 1 | ConvertFrom-Json
if (-not $probe) { throw "The probe gave no result:`n$($run.Output -join "`n")" }
$services = Invoke-LabGuest "(Get-Service RustyshineConsole, RustyshineNetwork -ErrorAction SilentlyContinue | ForEach-Object { `$_.Name + '=' + `$_.Status }) -join ' '" | Select-Object -Last 1

$checks = [ordered]@{
    # `setup verify` answers in Russian whatever the language of Windows.
    'the package is signed with a release key' = $verified -match 'подписан ключом выпуска'
    'Setup offered Update, not Install' = @($probe.pressed).Count -ge 1 -and @($probe.pressed)[0] -eq 'Update'
    'no UAC prompt' = -not $probe.uac
    'the last page of Setup offered the panel, as after a successful installation' = [bool]$probe.offered_panel
    'Setup ended without an error' = $probe.exit -eq 0
    "the installed version is $expected" = $probe.installed -eq $expected
    'both services run' = $services -match 'RustyshineConsole=Running' -and $services -match 'RustyshineNetwork=Running'
}
$summary = [pscustomobject]@{
    started = (Split-Path -Leaf $out)
    checkpoint = $Checkpoint
    before = $before
    setup = $build
    package = $verified
    probe = $probe
    services = $services
    passed = -not ($checks.Values -contains $false)
    checks = $checks
}
$summary | ConvertTo-Json -Depth 5 | Set-Content -LiteralPath (Join-Path $out 'summary.json') -Encoding utf8
"from $before to $expected"
$checks.Keys | ForEach-Object { "$(if ($checks[$_]) { 'ok  ' } else { 'FAIL' }) $_" }
"Setup asked: $($probe.question)"
"pressed: $(@($probe.pressed) -join ', ')"
if ($StartupEntry) { "startup entry: $($probe.startup_entry)" }
Write-Host "Report: $out"
if (-not $summary.passed) { exit 1 }
