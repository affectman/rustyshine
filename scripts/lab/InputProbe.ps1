<#
.SYNOPSIS
The game side of the lab's input scenario: a full-screen window on the lab user's desktop that
records what reaches it. Run it on the desktop through Invoke-InSession.ps1.

.DESCRIPTION
Writes <Directory>\ready once the window is up, and result.json when F12 arrives or
-TimeoutSeconds runs out: key presses by name, typed characters (Unicode text arrives as
WM_CHAR, emoji as surrogate pairs), mouse clicks with position, movement and wheel turns.
The client clicks the window first, as a player would, which gives it the keyboard focus.
#>
param([string]$Directory = 'C:\lab\window-probe', [int]$TimeoutSeconds = 90)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$dir = $Directory
New-Item -ItemType Directory -Force -Path $dir | Out-Null

$record = [ordered]@{
    keys = [Collections.Generic.List[string]]::new()
    text = [Text.StringBuilder]::new()
    codes = [Collections.Generic.List[int]]::new()
    clicks = [Collections.Generic.List[string]]::new()
    moves = 0
    wheel = [Collections.Generic.List[int]]::new()
    timeout = $false
}
$form = [Windows.Forms.Form]@{
    Text = 'Rustyshine input probe'
    FormBorderStyle = 'None'
    WindowState = 'Maximized'
    TopMost = $true
    KeyPreview = $true
    BackColor = [Drawing.Color]::FromArgb(24, 24, 32)
}
$label = [Windows.Forms.Label]@{
    Dock = 'Fill'
    ForeColor = [Drawing.Color]::White
    Font = [Drawing.Font]::new('Segoe UI', 28)
    TextAlign = 'MiddleCenter'
    Text = 'Rustyshine input probe'
}
$form.Controls.Add($label)

function Save-Result {
    $result = [ordered]@{
        keys = @($record.keys)
        text = $record.text.ToString()
        # UTF-16 code units as numbers: the JSON crosses an OEM-code-page console on the way back.
        codes = @($record.codes)
        clicks = @($record.clicks)
        moves = $record.moves
        wheel = @($record.wheel)
        timeout = $record.timeout
        width = $form.ClientSize.Width
        height = $form.ClientSize.Height
    }
    $result | ConvertTo-Json | Set-Content -LiteralPath "$dir\result.json" -Encoding utf8
}

$form.Add_KeyDown({
    param($s, $e)
    $record.keys.Add($e.KeyCode.ToString())
    if ($e.KeyCode -eq 'F12') { Save-Result; $form.Close() }
})
$form.Add_KeyPress({ param($s, $e) [void]$record.text.Append($e.KeyChar); $record.codes.Add([int]$e.KeyChar); $label.Text = $record.text.ToString() })
$handlers = { param($s, $e) $record.clicks.Add("$($e.Button)@$($e.X),$($e.Y)") }
$form.Add_MouseDown($handlers); $label.Add_MouseDown($handlers)
$moves = { $record.moves++ }
$form.Add_MouseMove($moves); $label.Add_MouseMove($moves)
$form.Add_MouseWheel({ param($s, $e) $record.wheel.Add($e.Delta) })
$form.Add_Shown({
    $form.Activate()
    Set-Content -LiteralPath "$dir\ready" -Value 'up'
})
$timer = [Windows.Forms.Timer]@{ Interval = $TimeoutSeconds * 1000 }
$timer.Add_Tick({ $record.timeout = $true; Save-Result; $form.Close() })
$timer.Start()
[void]$form.ShowDialog()
