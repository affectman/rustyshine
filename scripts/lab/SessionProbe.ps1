<#
.SYNOPSIS
What a sign-in scenario left in the guest, as one line of ASCII JSON. Run it in the guest as
administrator.

.DESCRIPTION
Reports who holds the console, what Rustyshine wrote to the Application log since -Since,
how many times the network service leased a stream monitor, how many Rustyshine monitors are
plugged right now and whether the user's display journal is still on disk.

Non-ASCII characters leave as \uXXXX: the guest console is in an OEM code page and would
garble them on the way back.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Since,
    [string]$User = 'rslab'
)
$ErrorActionPreference = 'Stop'
$from = [datetime]::Parse($Since)

$events = @(Get-WinEvent -FilterHashtable @{ LogName = 'Application'; ProviderName = 'Rustyshine'; StartTime = $from } -ErrorAction SilentlyContinue |
        Sort-Object TimeCreated | ForEach-Object {
            [pscustomobject]@{ at = $_.TimeCreated.ToString('HH:mm:ss.fff'); text = ($_.Message -replace '\s+', ' ') }
        })

# The network service writes UTC timestamps at the start of each line. Its open log shows a
# stale size and write time in the directory, so every file is read.
$leases = 0
Get-ChildItem 'C:\ProgramData\Rustyshine\service-logs\network' -Filter '*.log' -ErrorAction SilentlyContinue | ForEach-Object {
    foreach ($line in Get-Content -LiteralPath $_.FullName) {
        if ($line -match '^(\S+)\s.*Stream monitor leased' -and [datetime]::Parse($Matches[1]).ToLocalTime() -ge $from) { $leases++ }
    }
}

$console = (& quser.exe 2>$null | Where-Object { $_ -match '\sconsole\s' }) -replace '^[\s>]*(\S+).*$', '$1'
$report = [pscustomobject]@{
    console_user = "$console"
    events = $events
    leases = $leases
    monitors = @(Get-PnpDevice -Class Monitor -PresentOnly -ErrorAction SilentlyContinue | Where-Object InstanceId -like 'DISPLAY\RSV*').Count
    journal = Test-Path -LiteralPath "C:\Users\$User\AppData\Local\Rustyshine\display-state\recovery.json"
}
$json = $report | ConvertTo-Json -Depth 4 -Compress
[regex]::Replace($json, '[^\x00-\x7F]', { param($m) '\u{0:x4}' -f [int][char]$m.Value })
