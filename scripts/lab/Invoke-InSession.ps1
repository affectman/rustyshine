<#
.SYNOPSIS
Run PowerShell in the lab user's interactive desktop session and return its output and exit code.
Run it in the guest as administrator, usually over SSH from LabHost.psm1.

.DESCRIPTION
SSH runs in session 0, which has no desktop: Setup refuses to install there, and XInput,
Windows.Gaming.Input or a screenshot see nothing. This script registers a one-off scheduled
task for the signed-in lab user, runs the command in that user's session with the full
administrator token, so no UAC prompt appears, waits for it and removes the task again.

-Limited runs with the filtered token instead, as a double-click by the user would.
-Visible shows the console window, for probes that need a foreground window.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Command,
    [string]$User = 'rslab',
    [int]$TimeoutSeconds = 600,
    [switch]$Limited,
    [switch]$Visible
)
$ErrorActionPreference = 'Stop'

$session = Get-CimInstance Win32_Process -Filter "Name = 'explorer.exe'" |
    Where-Object { (Invoke-CimMethod -InputObject $_ -MethodName GetOwner).User -eq $User } |
    Select-Object -First 1
if (-not $session) { throw "$User has no desktop. Is automatic sign-in on and the guest restarted?" }

$id = [guid]::NewGuid().ToString('N')
$dir = New-Item -ItemType Directory -Force -Path "C:\lab\jobs\$id"
# The lab user must reach the job; jobs run with the user's own rights.
Set-Content -LiteralPath "$dir\command.ps1" -Value $Command -Encoding utf8
Set-Content -LiteralPath "$dir\wrapper.ps1" -Encoding utf8 -Value @"
`$ErrorActionPreference = 'Continue'
`$code = 0
try {
    & '$dir\command.ps1' *>&1 | Out-File -LiteralPath '$dir\output.txt' -Encoding utf8 -Width 4096
    `$code = if (`$?) { [int]`$LASTEXITCODE } else { 1 }
} catch {
    `$_ | Out-File -LiteralPath '$dir\output.txt' -Append -Encoding utf8
    `$code = 1
}
Set-Content -LiteralPath '$dir\exit.txt' -Value `$code
"@
$account = "$env:COMPUTERNAME\$User"
$acl = Get-Acl -LiteralPath $dir
$acl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new($account, 'Modify', 'ContainerInherit,ObjectInherit', 'None', 'Allow'))
Set-Acl -LiteralPath $dir -AclObject $acl

$window = if ($Visible) { 'Normal' } else { 'Hidden' }
$action = New-ScheduledTaskAction -Execute 'powershell.exe' `
    -Argument "-NoProfile -ExecutionPolicy Bypass -WindowStyle $window -File `"$dir\wrapper.ps1`""
$principal = New-ScheduledTaskPrincipal -UserId $account -LogonType Interactive `
    -RunLevel $(if ($Limited) { 'Limited' } else { 'Highest' })
$settings = New-ScheduledTaskSettingsSet -AllowStartIfOnBatteries -DontStopIfGoingOnBatteries `
    -ExecutionTimeLimit (New-TimeSpan -Seconds ($TimeoutSeconds + 30))
$name = "Job-$id"
Register-ScheduledTask -TaskPath '\RustyshineLab\' -TaskName $name -Action $action `
    -Principal $principal -Settings $settings | Out-Null
try {
    Start-ScheduledTask -TaskPath '\RustyshineLab\' -TaskName $name
    $deadline = (Get-Date).AddSeconds($TimeoutSeconds)
    while (-not (Test-Path -LiteralPath "$dir\exit.txt")) {
        if ((Get-Date) -gt $deadline) {
            Stop-ScheduledTask -TaskPath '\RustyshineLab\' -TaskName $name
            $partial = if (Test-Path -LiteralPath "$dir\output.txt") { Get-Content -LiteralPath "$dir\output.txt" -Raw }
            throw "The job did not finish in $TimeoutSeconds s. Output so far:`n$partial"
        }
        Start-Sleep -Milliseconds 200
    }
    if (Test-Path -LiteralPath "$dir\output.txt") { Get-Content -LiteralPath "$dir\output.txt" }
    $code = [int](Get-Content -LiteralPath "$dir\exit.txt" -Raw).Trim()
} finally {
    Unregister-ScheduledTask -TaskPath '\RustyshineLab\' -TaskName $name -Confirm:$false
    Remove-Item -LiteralPath $dir -Recurse -Force -ErrorAction SilentlyContinue
}
exit $code
