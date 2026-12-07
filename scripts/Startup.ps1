[CmdletBinding(SupportsShouldProcess)]
param(
    [ValidateSet('Enable','Disable','Console','Service')] [string]$Mode = 'Enable',
    [ipaddress]$BindAddress = '0.0.0.0',
    [ValidateRange(1029,65514)] [int]$Port = 47989
)
$ErrorActionPreference = 'Stop'
if ($BindAddress.AddressFamily -ne [Net.Sockets.AddressFamily]::InterNetwork) {
    throw 'Rustyshine requires an IPv4 address.'
}
$sid = [Security.Principal.WindowsIdentity]::GetCurrent().User.Value
$taskName = "Rustyshine-Console-$sid"
$key = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'

function Remove-ConsoleTask {
    $scheduler = New-Object -ComObject Schedule.Service
    $scheduler.Connect()
    try { $scheduler.GetFolder('\').DeleteTask($taskName, 0) }
    catch {
        if ($_.Exception.GetBaseException().HResult -ne -2147024894) { throw }
    }
}

$networkArgs = @(
    if ($PSBoundParameters.ContainsKey('BindAddress')) { "--bind $BindAddress" }
    if ($PSBoundParameters.ContainsKey('Port')) { "--port $Port" }
) -join ' '
. (Join-Path $PSScriptRoot 'ConsoleService.ps1')
if ($Mode -eq 'Service') {
    if ($PSCmdlet.ShouldProcess($install, 'Install Rustyshine Windows services')) {Install-ConsoleService}
    return
}
$installed = Get-Service RustyshineNetwork,RustyshineConsole -ErrorAction SilentlyContinue
if ($installed -and $Mode -ne 'Disable') {throw 'Disable the Windows services before changing startup mode.'}
if ($Mode -eq 'Disable') {
    if ($PSCmdlet.ShouldProcess($taskName, 'Disable Rustyshine startup')) {
        if ($installed) {Disable-ConsoleService}
        Remove-ConsoleTask
        Remove-ItemProperty -LiteralPath $key -Name Rustyshine -ErrorAction SilentlyContinue
    }
    return
}

$exe = (Resolve-Path -LiteralPath (Join-Path $PSScriptRoot 'rustyshine.exe')).Path
$arguments = $networkArgs
if ($Mode -eq 'Enable') {
    if ($PSCmdlet.ShouldProcess($exe, 'Enable startup at sign-in')) {
        New-ItemProperty -LiteralPath $key -Name Rustyshine -PropertyType String -Value ('"{0}" {1}' -f $exe,$arguments) -Force | Out-Null
        Remove-ConsoleTask
    }
    return
}

$scheduler = New-Object -ComObject Schedule.Service
$scheduler.Connect()
$folder = $scheduler.GetFolder('\')
$task = $scheduler.NewTask(0)
$task.RegistrationInfo.Description = 'Start Rustyshine in the console session of its signed-in owner.'
$task.Principal.UserId = $sid
$task.Principal.LogonType = 3 # TASK_LOGON_INTERACTIVE_TOKEN
$task.Principal.RunLevel = 0 # TASK_RUNLEVEL_LUA
$task.Settings.ExecutionTimeLimit = 'PT0S'
$task.Settings.DisallowStartIfOnBatteries = $false
$task.Settings.StopIfGoingOnBatteries = $false
$task.Settings.MultipleInstances = 2 # TASK_INSTANCES_IGNORE_NEW
$logon = $task.Triggers.Create(9) # TASK_TRIGGER_LOGON
$logon.UserId = $sid
foreach ($state in 1,8) { # TASK_CONSOLE_CONNECT, TASK_SESSION_UNLOCK
    $trigger = $task.Triggers.Create(11) # TASK_TRIGGER_SESSION_STATE_CHANGE
    $trigger.UserId = $sid
    $trigger.StateChange = $state
    $trigger.Delay = 'PT5S'
}
$action = $task.Actions.Create(0)
$action.Path = $exe
$action.WorkingDirectory = $PSScriptRoot
$action.Arguments = "--console-host $arguments"
# Ask the scheduler to validate the full definition, including during -WhatIf.
$null = $folder.RegisterTaskDefinition($taskName, $task, 1, $sid, $null, 3, $null)
if ($PSCmdlet.ShouldProcess($taskName, 'Register console startup for the current user')) {
    $null = $folder.RegisterTaskDefinition($taskName, $task, 6, $sid, $null, 3, $null)
    Remove-ItemProperty -LiteralPath $key -Name Rustyshine -ErrorAction SilentlyContinue
}
