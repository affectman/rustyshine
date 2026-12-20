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

The result is one JSON line: what the first page said, the buttons pressed, whether the last
page offered the panel (Setup shows that button only after a successful installation),
whether the UAC prompt of Windows was seen, the exit code of Setup and the version installed
afterwards.
#>
[CmdletBinding()]
param(
    [Parameter(Mandatory)][string]$Setup,
    [int]$TimeoutSeconds = 300
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName UIAutomationClient, UIAutomationTypes, System.Windows.Forms
Add-Type -Namespace Lab -Name Window -MemberDefinition '[DllImport("user32.dll")] public static extern bool PostMessageW(System.IntPtr window, uint message, System.IntPtr w, System.IntPtr l);'

# The lab guest is an English Windows, and Setup speaks Russian only on a Russian one.
$update = 'Update'
$close = 'Close'
$cancel = 'Cancel'
$panel = 'Open the Rustyshine panel'
$process = Start-Process -FilePath $Setup -PassThru
$deadline = (Get-Date).AddSeconds($TimeoutSeconds)
$question = ''
$pressed = [Collections.Generic.List[string]]::new()
$installed = $false
$uac = $false
$automation = [Windows.Automation.AutomationElement]
$own = [Windows.Automation.PropertyCondition]::new($automation::ProcessIdProperty, $process.Id)

# The buttons of a task dialog are panes, and only its first page gives its elements ids: a
# button is known by its name. It takes no Invoke pattern, so it is focused and pressed.
function Press($Button, [string]$Name) {
    $invoke = $null
    if ($Button.TryGetCurrentPattern([Windows.Automation.InvokePattern]::Pattern, [ref]$invoke)) {
        $invoke.Invoke()
    } else {
        try { $Button.SetFocus() } catch [InvalidOperationException] { return }
        [Windows.Forms.SendKeys]::SendWait(' ')
    }
    $pressed.Add($Name)
}

# The pages after the first one give their buttons no focus to take. Closing the window is
# the Close button: the dialog refuses it while the run goes on and ends with it afterwards.
function Close-Page($Window) {
    [void][Lab.Window]::PostMessageW([IntPtr]$Window.Current.NativeWindowHandle, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero)
    if ($pressed -notcontains $close) { $pressed.Add($close) }
}
# A run that failed ends on a page without the panel button: that page is closed once the
# run has had this long.
$giveUp = $null

while (-not $process.HasExited -and (Get-Date) -lt $deadline) {
    if (Get-Process -Name consent -ErrorAction SilentlyContinue) { $uac = $true }
    foreach ($window in $automation::RootElement.FindAll([Windows.Automation.TreeScope]::Children, $own)) {
        try {
            $found = @{}
            $said = [Collections.Generic.List[string]]::new()
            foreach ($element in $window.FindAll([Windows.Automation.TreeScope]::Descendants, [Windows.Automation.Condition]::TrueCondition)) {
                $name = $element.Current.Name
                if ($name -in $update, $close, $cancel, $panel) { $found[$name] = $element }
                elseif ($element.Current.ControlType -eq [Windows.Automation.ControlType]::Text -and $name) { $said.Add($name) }
            }
            if (-not $question -and $said.Count) { $question = $said -join ' | ' }
            if ($found.ContainsKey($panel)) { $installed = $true }
            if ($found.ContainsKey($update) -and $pressed.Count -eq 0) {
                Press $found[$update] $update
                $giveUp = (Get-Date).AddSeconds(150)
            } elseif ($pressed -contains $update -and ($found.ContainsKey($panel) -or (Get-Date) -gt $giveUp)) {
                Close-Page $window
            } elseif ($pressed.Count -eq 0 -and $found.ContainsKey($cancel) -and -not $found.ContainsKey($update)) {
                # "Install" and "Cancel": this Setup would go through UAC. Not the path under test.
                Press $found[$cancel] $cancel
            }
        } catch [Windows.Automation.ElementNotAvailableException] {
            # The page changed under the search: the next pass reads the new one.
        }
    }
    Start-Sleep -Milliseconds 300
}
if (-not $process.HasExited) { $process.Kill() }
$process.WaitForExit()
# The executable writes the first lines of its log to stderr, which Windows PowerShell turns
# into errors: they must not end the probe before it has reported.
$ErrorActionPreference = 'Continue'
$version = & "$env:ProgramFiles\Rustyshine\rustyshine.exe" setup version 2>&1 |
    ForEach-Object { "$_" } | Where-Object { $_ -match '^\d+\.\d+\.\d+\+\S+$' } | Select-Object -Last 1
[pscustomobject]@{
    exit = $process.ExitCode
    question = $question
    pressed = $pressed
    offered_panel = $installed
    uac = $uac
    installed = "$version"
} | ConvertTo-Json -Compress
