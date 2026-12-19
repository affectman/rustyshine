<#
.SYNOPSIS
Start a Rustyshine-Setup.exe the way a double-click does and press the buttons of its window.
Run it on the lab user's desktop with the filtered token (Invoke-InSession.ps1 -Limited).

.DESCRIPTION
A signed Setup started by the owner of an installed host offers "Update" and hands itself to
the SYSTEM broker, which installs it without UAC. Any other Setup offers "Install" and asks
Windows for administrator rights. Only the user's own double-click takes the first path, so
this probe is that double-click: it presses Update, waits for the last page and closes it.
It never presses Install: the UAC prompt that follows has nobody to answer it.

The result is one JSON line: the pages the window showed, the buttons pressed, whether the
UAC prompt of Windows was seen, the exit code of Setup and the version installed afterwards.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Setup,
    [int]$TimeoutSeconds = 300
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes

# The lab guest is an English Windows, and Setup speaks Russian only on a Russian one.
$update = @('Update')
$close = @('Close')
$cancel = @('Cancel')
$process = Start-Process -FilePath $Setup -PassThru
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$pages = [Collections.Generic.List[string]]::new()
$pressed = [Collections.Generic.List[string]]::new()
$uac = $false
$automation = [Windows.Automation.AutomationElement]
$own = [Windows.Automation.PropertyCondition]::new($automation::ProcessIdProperty, $process.Id)
$buttons = [Windows.Automation.PropertyCondition]::new($automation::ControlTypeProperty, [Windows.Automation.ControlType]::Button)
$texts = [Windows.Automation.PropertyCondition]::new($automation::ControlTypeProperty, [Windows.Automation.ControlType]::Text)

function Press($Button) {
    $Button.GetCurrentPattern([Windows.Automation.InvokePattern]::Pattern).Invoke()
    $pressed.Add($Button.Current.Name)
}

while (-not $process.HasExited -and (Get-Date) -lt $deadline) {
    if (Get-Process -Name consent -ErrorAction SilentlyContinue) { $uac = $true }
    foreach ($window in $automation::RootElement.FindAll([Windows.Automation.TreeScope]::Children, $own)) {
        try {
            $page = @($window.FindAll([Windows.Automation.TreeScope]::Descendants, $texts) | ForEach-Object { $_.Current.Name }) -join ' | '
            if ($page -and $pages -notcontains $page) { $pages.Add($page) }
            $found = @{}
            foreach ($button in $window.FindAll([Windows.Automation.TreeScope]::Descendants, $buttons)) {
                $found[$button.Current.Name] = $button
            }
            $offer = $update | Where-Object { $found.ContainsKey($_) } | Select-Object -First 1
            $done = $close | Where-Object { $found.ContainsKey($_) } | Select-Object -First 1
            $refuse = $cancel | Where-Object { $found.ContainsKey($_) } | Select-Object -First 1
            if ($offer -and $pressed.Count -eq 0) {
                Press $found[$offer]
            } elseif ($done) {
                Press $found[$done]
            } elseif ($refuse -and $pressed.Count -eq 0 -and -not $offer) {
                # "Install" and "Cancel": this Setup would go through UAC. Not the path under test.
                Press $found[$refuse]
            }
        } catch [Windows.Automation.ElementNotAvailableException] {
            # The page changed under the search: the next pass reads the new one.
        }
    }
    Start-Sleep -Milliseconds 300
}
if (-not $process.HasExited) { $process.Kill() }
$process.WaitForExit()
$installed = & "$env:ProgramFiles\Rustyshine\rustyshine.exe" setup version 2>$null | Select-Object -Last 1
[pscustomobject]@{
    exit = $process.ExitCode
    pages = $pages
    pressed = $pressed
    uac = $uac
    installed = "$installed"
} | ConvertTo-Json -Compress
