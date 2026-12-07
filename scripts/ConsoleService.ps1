# Dot-sourced by Startup.ps1. Only the install tree contains privileged binaries.
$install = Join-Path ([Environment]::GetFolderPath('ProgramFiles')) 'Rustyshine'
$store = Join-Path $install 'profile'
$ownerDir = Join-Path $install 'owner'
function Invoke-ServiceControl([string[]]$Arguments) {
    $result = & "$env:SystemRoot\System32\sc.exe" @Arguments
    if ($LASTEXITCODE) { throw ($result -join ' ') }
}
function Protect-Directory($Path,$Grants) {
    $acl = New-Object Security.AccessControl.DirectorySecurity
    $acl.SetAccessRuleProtection($true,$false)
    foreach ($item in $Grants.GetEnumerator()) {
        $principal = New-Object Security.Principal.SecurityIdentifier($item.Key)
        $rule = New-Object Security.AccessControl.FileSystemAccessRule($principal,$item.Value,'ContainerInherit,ObjectInherit','None','Allow')
        $acl.AddAccessRule($rule)
    }
    Set-Acl -LiteralPath $Path -AclObject $acl
}
function Assert-Administrator {
    $user = [Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()
    if (!$user.IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)) { throw 'Open PowerShell as administrator for Windows service setup.' }
    $ownerSid = & (Join-Path $PSScriptRoot 'rustyshine.exe') setup interactive-owner
    if ($LASTEXITCODE -ne 0 -or $ownerSid -ne $sid) { throw 'Run the service script under its interactive owner, or use Rustyshine-Setup.exe.' }
}
function Remove-Services {
    foreach ($name in 'RustyshineNetwork','RustyshineConsole') {
        $service = Get-Service -Name $name -ErrorAction SilentlyContinue
        if ($service) {
            Stop-Service $name -ErrorAction Stop
            $service.Dispose()
            Invoke-ServiceControl @('delete',$name)
        }
    }
}
function Invoke-ConsoleLifecycle([scriptblock]$Action, [switch]$Installing) {
    Assert-Administrator
    $setupArgs = @('setup', 'protect-lifecycle')
    if ($Installing) { $setupArgs += '--install' }
    & (Join-Path $PSScriptRoot 'rustyshine.exe') @setupArgs
    if ($LASTEXITCODE -ne 0) { throw 'Cannot establish a protected installer directory.' }
    $staging = Join-Path $install 'staging'
    $lock = [IO.File]::Open((Join-Path $staging 'apply.lock'), 'OpenOrCreate', 'ReadWrite', 'None')
    try { & $Action } finally { $lock.Dispose() }
}
function Disable-ConsoleService { Invoke-ConsoleLifecycle { Disable-ConsoleServiceLocked } }
function Install-ConsoleService { Invoke-ConsoleLifecycle { Install-ConsoleServiceLocked } -Installing }
function Disable-ConsoleServiceLocked {
    $owner = Get-Content -LiteralPath (Join-Path $install 'owner.sid') -Raw
    if ($owner.Trim() -ne $sid) { throw 'Use the account that installed this host.' }
    Remove-Services
    Remove-ItemProperty -LiteralPath 'HKLM:\SOFTWARE\Rustyshine\Console' -Name ApprovedInputOwner -ErrorAction SilentlyContinue
    Remove-Item -LiteralPath 'HKLM:\SYSTEM\CurrentControlSet\Services\EventLog\Application\Rustyshine' -Recurse -Force -ErrorAction SilentlyContinue
    # The next ordinary host imports the snapshot with the owner token.
    $grants = @{'S-1-5-18'='FullControl';'S-1-5-32-544'='FullControl'}
    $grants[$sid]='ReadAndExecute'
    Protect-Directory $store $grants
    [IO.File]::WriteAllText((Join-Path $ownerDir 'retired'),[guid]::NewGuid().ToString())
}
function Install-ConsoleServiceLocked {
    if (Get-Service RustyshineNetwork,RustyshineConsole -ErrorAction SilentlyContinue) {
        throw 'Disable the existing Windows services before updating.'
    }
    $local = Join-Path ([Environment]::GetFolderPath('LocalApplicationData')) 'Rustyshine'
    if (Test-Path (Join-Path $local 'host.lock')) {
        try { $lock = [IO.File]::Open((Join-Path $local 'host.lock'),'Open','ReadWrite','None'); $lock.Dispose() }
        catch { throw 'Exit the running Rustyshine host from its tray before installing.' }
    }
    $sentinel = Join-Path $install 'owner.sid'
    if ((!(Test-Path $sentinel) -and @(Get-ChildItem -LiteralPath $install -Force | Where-Object Name -ne 'staging').Count -gt 0) -or
        ((Test-Path $sentinel) -and (Get-Content $sentinel -Raw).Trim() -ne $sid)) {
        throw 'The Program Files destination already exists with another owner.'
    }
    if (!(Test-Path -LiteralPath $sentinel)) {
        $temporary = Join-Path $install ([guid]::NewGuid().ToString())
        [IO.File]::WriteAllText($temporary, $sid)
        try { [IO.File]::Move($temporary, $sentinel) } finally {
            if ([IO.File]::Exists($temporary)) { [IO.File]::Delete($temporary) }
        }
    }
    foreach ($path in $install,$store,$ownerDir) {
        if ((Test-Path -LiteralPath $path) -and ((Get-Item -LiteralPath $path -Force).Attributes -band [IO.FileAttributes]::ReparsePoint)) {
            throw 'Unexpected link in install tree.'
        }
        $null=New-Item -Type Directory -Force -Path $path
    }
    $exeInstalled=Join-Path $install 'rustyshine.exe'
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'rustyshine.exe') -Destination $exeInstalled -Force
    $restricted = @{'S-1-5-18'='FullControl';'S-1-5-32-544'='FullControl'}
    $ownerAcl=$restricted.Clone()
    $ownerAcl[$sid]='ReadAndExecute'
    Protect-Directory $ownerDir $ownerAcl
    Protect-Directory $store $restricted
    $account='NT SERVICE\RustyshineNetwork'
    $brokerCmd='"{0}" --console-service {1}' -f $exeInstalled,$sid
    $networkCmd='"{0}" --network-service {1} --data-dir "{2}"' -f $exeInstalled,$networkArgs,$store
    try {
        New-Service -Name RustyshineConsole -BinaryPathName $brokerCmd -StartupType Automatic | Out-Null
        $created=Invoke-CimMethod -ClassName Win32_Service -MethodName Create -Arguments @{
            Name='RustyshineNetwork';DisplayName='Rustyshine Network';PathName=$networkCmd
            StartMode='Automatic';StartName=$account;ServiceType=[byte]16;ErrorControl=[byte]1
            ServiceDependencies=[string[]]@('RustyshineConsole')
        }
        if ($created.ReturnValue) {throw "Service registration failed: $($created.ReturnValue)"}
        Invoke-ServiceControl @('privs','RustyshineNetwork','SeChangeNotifyPrivilege')
        # Release builds abort on panic. SCM restarts either service instead of leaving the host offline.
        foreach ($name in 'RustyshineConsole','RustyshineNetwork') {
            Invoke-ServiceControl @('failure',$name,'reset=','86400','actions=','restart/2000/restart/5000/restart/30000')
            Invoke-ServiceControl @('failureflag',$name,'1')
        }
        $serviceSid=([Security.Principal.NTAccount]$account).Translate([Security.Principal.SecurityIdentifier]).Value
        & $exeInstalled setup protect-service-data
        if ($LASTEXITCODE -ne 0) { throw 'Could not secure the service profile and log directories.' }
        $retired=Join-Path $ownerDir 'retired'
        & $exeInstalled setup import-profile
        if ($LASTEXITCODE -ne 0) { throw 'Could not migrate the owner profile.' }
        $panelPortFile=Join-Path $ownerDir 'panel-port'
        [IO.File]::WriteAllText($panelPortFile,[string]($Port+1))
        $panelPortAcl=Get-Acl -LiteralPath $panelPortFile
        $panelPortAcl.AddAccessRule([Security.AccessControl.FileSystemAccessRule]::new(
            [Security.Principal.SecurityIdentifier]::new($serviceSid),'Read','Allow'))
        Set-Acl -LiteralPath $panelPortFile -AclObject $panelPortAcl
        Start-Service RustyshineNetwork
        $ready=$false
        for ($i=0;$i -lt 30;$i++) {
            try {
                $savedNetwork=Join-Path $store 'network.json'
                $effectiveIp=$BindAddress.ToString()
                $effectivePort=$Port
                if (Test-Path -LiteralPath $savedNetwork) {
                    $saved=Get-Content -Raw -LiteralPath $savedNetwork | ConvertFrom-Json
                    $candidates = @($saved.pending, $saved.confirmed) | Where-Object { $null -ne $_ }
                } else {
                    $candidates = @([pscustomobject]@{bind=$effectiveIp;base=$effectivePort})
                }
                foreach ($candidate in $candidates) {
                    $effectiveIp = if ($networkArgs -match '--bind ') { $BindAddress.ToString() } else { $candidate.bind }
                    $effectivePort = if ($networkArgs -match '--port ') { $Port } else { $candidate.base }
                    $ip = switch ($effectiveIp) { '0.0.0.0' { '127.0.0.1' } '::' { '[::1]' } default { $effectiveIp } }
                    try {
                        $reply=Invoke-WebRequest -UseBasicParsing -TimeoutSec 1 -Uri ("http://{0}:{1}/serverinfo" -f $ip,$effectivePort)
                        if ($reply.Content -match 'RUSTYSHINE_SERVER_' -and (Get-Service RustyshineNetwork).Status -eq 'Running') {$ready=$true;break}
                    } catch { $lastProbeError = $_ }
                }
                if ($ready) { break }
            } catch { $lastProbeError = $_ }
            Start-Sleep -Milliseconds 200
        }
        if (!$ready) { throw "Network service failed to bind and start. $lastProbeError" }
        if (Test-Path $retired) {Remove-Item -LiteralPath $retired}
        Remove-ConsoleTask
        Remove-ItemProperty -LiteralPath $key -Name Rustyshine -ErrorAction SilentlyContinue
        Write-Output "Service installed. Open the panel from the Rustyshine tray icon."
    } catch {
        Remove-Services
        throw
    }
}
