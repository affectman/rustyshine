<#
.SYNOPSIS
The game side of the lab's picture scenario: a full-screen window on the lab user's desktop
with a pattern frame_check.py knows, whose centre square flips on every Space press. Run it on
the desktop through Invoke-InSession.ps1.

.DESCRIPTION
Quadrants red, green, blue and white; the centre square starts black and turns yellow on the
first Space, black on the second, and so on. A small strip in the corner of the white quadrant
changes on every timer tick, as a game redraws every frame, so the desktop is composed on the
display's rhythm the whole time and not only when a key flips the square. Writes <Directory>\ready once the pattern is on
screen, and result.json with the number of presses and the window size when F12 arrives or
-TimeoutSeconds runs out. The client clicks the window first, as a player would, which gives it the keyboard focus.
#>
param([string]$Directory = 'C:\lab\window-probe', [int]$TimeoutSeconds = 90)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
New-Item -ItemType Directory -Force -Path $Directory | Out-Null

$colors = @{
    red = [Drawing.Color]::FromArgb(220, 30, 30)
    green = [Drawing.Color]::FromArgb(30, 200, 60)
    blue = [Drawing.Color]::FromArgb(40, 60, 220)
    white = [Drawing.Color]::FromArgb(240, 240, 240)
    off = [Drawing.Color]::FromArgb(0, 0, 0)
    on = [Drawing.Color]::FromArgb(250, 220, 0)
    pulse = [Drawing.Color]::FromArgb(200, 200, 200)
}
$state = @{ presses = 0; timeout = $false; pulse = $false }
$form = [Windows.Forms.Form]@{
    Text = 'Rustyshine frame probe'
    FormBorderStyle = 'None'
    WindowState = 'Maximized'
    TopMost = $true
    KeyPreview = $true
    BackColor = $colors.white
}
$quadrants = foreach ($name in 'red', 'green', 'blue', 'white') {
    $panel = [Windows.Forms.Panel]@{ BackColor = $colors[$name] }
    $form.Controls.Add($panel)
    $panel
}
$centre = [Windows.Forms.Panel]@{ BackColor = $colors.off }
$form.Controls.Add($centre)
$centre.BringToFront()
$pulse = [Windows.Forms.Panel]@{ BackColor = $colors.white }
$form.Controls.Add($pulse)
$pulse.BringToFront()

function Set-Layout {
    $w = $form.ClientSize.Width; $h = $form.ClientSize.Height
    $half = [Drawing.Size]::new([int]($w / 2), [int]($h / 2))
    $quadrants[0].Bounds = [Drawing.Rectangle]::new([Drawing.Point]::new(0, 0), $half)
    $quadrants[1].Bounds = [Drawing.Rectangle]::new([Drawing.Point]::new($half.Width, 0), $half)
    $quadrants[2].Bounds = [Drawing.Rectangle]::new([Drawing.Point]::new(0, $half.Height), $half)
    $quadrants[3].Bounds = [Drawing.Rectangle]::new([Drawing.Point]::new($half.Width, $half.Height), $half)
    $centre.Bounds = [Drawing.Rectangle]::new([int]($w * 0.35), [int]($h * 0.35), [int]($w * 0.3), [int]($h * 0.3))
    # Clear of every point frame_check.py reads: quadrant samples at 0.2 and 0.8, the centre.
    $pulse.Bounds = [Drawing.Rectangle]::new([int]($w * 0.9), [int]($h * 0.9), [int]($w * 0.07), [int]($h * 0.07))
}

function Save-Result {
    $size = $form.ClientSize
    [ordered]@{ presses = $state.presses; timeout = $state.timeout; width = $size.Width; height = $size.Height } | ConvertTo-Json |
        Set-Content -LiteralPath "$Directory\result.json" -Encoding utf8
}

$form.Add_Resize({ Set-Layout })
$form.Add_KeyDown({
    param($s, $e)
    if ($e.KeyCode -eq 'Space') {
        $state.presses++
        $centre.BackColor = if ($state.presses % 2) { $colors.on } else { $colors.off }
        # Paint now, not when the message queue next idles.
        $centre.Update()
    } elseif ($e.KeyCode -eq 'F12') {
        Save-Result
        $form.Close()
    }
})
$form.Add_Shown({
    Set-Layout
    $form.Activate()
    $form.Refresh()
    Set-Content -LiteralPath "$Directory\ready" -Value 'up'
})
$animation = [Windows.Forms.Timer]@{ Interval = 15 }
$animation.Add_Tick({
    $state.pulse = -not $state.pulse
    $pulse.BackColor = if ($state.pulse) { $colors.pulse } else { $colors.white }
    $pulse.Update()
})
$animation.Start()
$timer = [Windows.Forms.Timer]@{ Interval = $TimeoutSeconds * 1000 }
$timer.Add_Tick({ $state.timeout = $true; Save-Result; $form.Close() })
$timer.Start()
[void]$form.ShowDialog()
