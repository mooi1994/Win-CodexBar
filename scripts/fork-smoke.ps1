<#
.SYNOPSIS
Opens the native app on made-up usage, then shows one sample reminder.
Saves a screenshot of each step. Fails when a window never opens or Windows
refuses the toast. For the fork's hosted build; it uses no real account.
#>
param(
    [Parameter(Mandatory)][string]$Exe,
    [Parameter(Mandatory)][string]$Out
)
$ErrorActionPreference = 'Stop'
Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$Exe = (Resolve-Path $Exe).Path
New-Item -ItemType Directory -Force $Out | Out-Null
$Out = (Resolve-Path $Out).Path
Set-TimeZone -Id 'Singapore Standard Time'

function Save-Screen([string]$Name) {
    $b = [Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = [Drawing.Bitmap]::new($b.Width, $b.Height)
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
    $bmp.Save((Join-Path $Out "$Name.png"))
    $g.Dispose(); $bmp.Dispose()
}

Add-Type -Namespace Fork -Name Input -MemberDefinition @'
[DllImport("user32.dll")] public static extern bool SetCursorPos(int x, int y);
[DllImport("user32.dll")] public static extern void mouse_event(uint flags, int dx, int dy, int data, UIntPtr extra);
[DllImport("user32.dll")] public static extern void keybd_event(byte key, byte scan, uint flags, UIntPtr extra);
'@

# Session resets in 2 h 10 min, weekly in 3 days.
$seed = Get-Content (Join-Path $PSScriptRoot '..\apps\desktop-gpui\eval\seed3.json') -Raw | ConvertFrom-Json
foreach ($p in $seed) {
    foreach ($w in @($p.primary, $p.secondary) | Where-Object { $_ }) {
        $at = if ($w.windowMinutes -eq 300) { (Get-Date).AddMinutes(130) } else { (Get-Date).AddDays(3) }
        $w.resetsAt = $at.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    }
}
# One bar of each color: Codex 66% left, Claude 18% left, Codex weekly 5% left.
$codex = $seed | Where-Object providerId -eq 'codex'
$codex.secondary.usedPercent = 95
$codex.secondary.remainingPercent = 5
$seedFile = Join-Path $env:TEMP 'fork-seed.json'
ConvertTo-Json $seed -Depth 20 | Set-Content $seedFile -Encoding utf8NoBOM

# Widget data: two Claude accounts and every color.
$items = Get-Content (Join-Path $PSScriptRoot '..\apps\desktop-gpui\eval\widget-seed.json') -Raw | ConvertFrom-Json
$offset = (Get-Date).ToUniversalTime() - [datetime]::SpecifyKind([datetime]'2026-12-27T12:00:00', 'Utc')
foreach ($p in $items) {
    foreach ($w in @($p.primary, $p.secondary) | Where-Object { $_ -and $_.resetsAt }) {
        $w.resetsAt = (([datetime]$w.resetsAt).ToUniversalTime() + $offset).ToString('yyyy-MM-ddTHH:mm:ssZ')
    }
}
$widgetSeed = Join-Path $env:TEMP 'fork-widget-seed.json'
ConvertTo-Json $items -Depth 20 | Set-Content $widgetSeed -Encoding utf8NoBOM

function Test-Window([string]$Name, [hashtable]$Vars, [switch]$Scroll) {
    foreach ($k in $Vars.Keys) { Set-Item "env:$k" $Vars[$k] }
    $err = Join-Path $Out "$Name.err.log"
    $p = Start-Process $Exe -PassThru -RedirectStandardError $err
    Start-Sleep 20
    Save-Screen $Name
    if ($Scroll) {
        # Bottom of the page, then a little up: the reminder switch sits there.
        $null = [Fork.Input]::SetCursorPos(620, 400)
        foreach ($step in 1..60) { [Fork.Input]::mouse_event(0x0800, 0, 0, -480, [UIntPtr]::Zero); Start-Sleep -Milliseconds 30 }
        Start-Sleep 2
        Save-Screen "$Name-bottom"
        foreach ($up in 1..2) {
            foreach ($step in 1..4) { [Fork.Input]::mouse_event(0x0800, 0, 0, 120, [UIntPtr]::Zero); Start-Sleep -Milliseconds 30 }
            Start-Sleep 1
            Save-Screen "$Name-bottom-up$up"
        }
    }
    $p.Refresh()
    $alive = -not $p.HasExited
    if ($alive) { Stop-Process $p -Force; $p.WaitForExit() }
    foreach ($k in $Vars.Keys) { Remove-Item "env:$k" }
    if (-not $alive) { throw "$Name closed by itself, exit code $($p.ExitCode)" }
    Write-Host "PASS $Name stays open"
}

Test-Window 'flyout' @{ CODEXBAR_SEED_USAGE_JSON = $seedFile; CODEXBAR_PROOF_WINDOW_ORIGIN = '40,20' }
foreach ($id in 'claude', 'cursor') {
    Test-Window "settings-$id" @{ CODEXBAR_SEED_USAGE_JSON = $seedFile; CODEXBAR_PROOF_MODE = "settings:providers:$id" } -Scroll
}
Test-Window 'settings-menu' @{ CODEXBAR_SEED_USAGE_JSON = $seedFile; CODEXBAR_PROOF_MODE = 'settings:menu' }
Test-Window 'settings-notifications' @{ CODEXBAR_SEED_USAGE_JSON = $seedFile; CODEXBAR_PROOF_MODE = 'settings:notifications' }

# The desktop widget: both styles, then on the desktop with a window over it and
# after Show Desktop.
function Send-WinKey([byte]$Key) {
    [Fork.Input]::keybd_event(0x5B, 0, 0, [UIntPtr]::Zero)
    [Fork.Input]::keybd_event($Key, 0, 0, [UIntPtr]::Zero)
    [Fork.Input]::keybd_event($Key, 0, 2, [UIntPtr]::Zero)
    [Fork.Input]::keybd_event(0x5B, 0, 2, [UIntPtr]::Zero)
}
$widgetDir = Join-Path $env:TEMP 'fork-widget'
New-Item -ItemType Directory -Force $widgetDir | Out-Null
$env:CODEXBAR_CONFIG = Join-Path $widgetDir 'settings.json'
$env:CODEXBAR_PROOF_MODE = 'widget'
$env:CODEXBAR_SEED_USAGE_JSON = $widgetSeed
foreach ($case in @(@('large', 'true'), @('compact', 'true'), @('large', 'false'))) {
    $style, $top = $case
    $name = if ($top -eq 'true') { "widget-$style" } else { 'widget-desktop' }
    "{`"style`":`"$style`",`"on_top`":$top}" | Set-Content (Join-Path $widgetDir 'desktop-widget.json') -Encoding utf8NoBOM
    $p = Start-Process $Exe -PassThru -RedirectStandardError (Join-Path $Out "$name.err.log")
    Start-Sleep 12
    Save-Screen $name
    if ($name -eq 'widget-large') {
        # Click "Compact", then "On top", on the card; both choices must be saved.
        $left = [Windows.Forms.SystemInformation]::PrimaryMonitorSize.Width - 640 - 24
        foreach ($click in @(@(491, 'clicked-compact'), @(503, 'clicked-on-top'))) {
            $null = [Fork.Input]::SetCursorPos($left + $click[0], 24 + 20)
            Start-Sleep -Milliseconds 300
            [Fork.Input]::mouse_event(2, 0, 0, 0, [UIntPtr]::Zero)
            [Fork.Input]::mouse_event(4, 0, 0, 0, [UIntPtr]::Zero)
            Start-Sleep 2
            Save-Screen "widget-$($click[1])"
        }
        $saved = Get-Content (Join-Path $widgetDir 'desktop-widget.json') -Raw | ConvertFrom-Json
        if ($saved.style -ne 'compact' -or $saved.on_top) { throw "clicks on the widget were not saved: $saved" }
        Write-Host 'PASS the widget switches style and stacking by click'
    }
    if ($top -eq 'false') {
        Send-WinKey 0x44
        Start-Sleep 3
        Save-Screen "$name-show-desktop"
        $cover = Start-Process notepad -PassThru
        Start-Sleep 4
        Save-Screen "$name-covered"
        Stop-Process $cover -Force -ErrorAction SilentlyContinue
        Get-Process notepad -ErrorAction SilentlyContinue | Stop-Process -Force
    }
    $p.Refresh()
    if ($p.HasExited) { throw "$name closed by itself, exit code $($p.ExitCode)" }
    Stop-Process $p -Force; $p.WaitForExit()
    Write-Host "PASS $name stays open"
}
Remove-Item env:CODEXBAR_CONFIG, env:CODEXBAR_PROOF_MODE, env:CODEXBAR_SEED_USAGE_JSON

# The float bar: every pill opens a card with its reset times while the mouse is
# on it, under the bar or above it at the bottom of the screen, and leaving closes it.
$cardColor = [Drawing.Color]::FromArgb(0x1f, 0x21, 0x26).ToArgb()
function Get-CardPixels {
    $b = [Windows.Forms.SystemInformation]::VirtualScreen
    $bmp = [Drawing.Bitmap]::new($b.Width, $b.Height)
    $g = [Drawing.Graphics]::FromImage($bmp)
    $g.CopyFromScreen($b.Location, [Drawing.Point]::Empty, $b.Size)
    $count = 0
    for ($x = 0; $x -lt $b.Width; $x += 8) {
        for ($y = 0; $y -lt $b.Height; $y += 8) { if ($bmp.GetPixel($x, $y).ToArgb() -eq $cardColor) { $count++ } }
    }
    $g.Dispose(); $bmp.Dispose()
    $count
}
$barDir = Join-Path $env:TEMP 'fork-bar'
New-Item -ItemType Directory -Force $barDir | Out-Null
$env:CODEXBAR_CONFIG = Join-Path $barDir 'settings.json'
$env:CODEXBAR_PROOF_MODE = 'floatbar'
$env:CODEXBAR_SEED_USAGE_JSON = $widgetSeed
'{"enabled_providers":["codex","claude","antigravity","deepseek"],"float_bar_enabled":true}' |
    Set-Content $env:CODEXBAR_CONFIG -Encoding utf8NoBOM
$screenH = [Windows.Forms.SystemInformation]::PrimaryMonitorSize.Height
foreach ($case in @(@('floatbar', 100), @('floatbar-bottom', ($screenH - 90)))) {
    $name, $top = $case
    $env:CODEXBAR_PROOF_WINDOW_ORIGIN = "100,$top"
    $null = [Fork.Input]::SetCursorPos(900, 400)
    $p = Start-Process $Exe -PassThru -RedirectStandardError (Join-Path $Out "$name.err.log")
    Start-Sleep 12
    Save-Screen $name
    if ((Get-CardPixels) -gt 20) { throw "$name shows a card without the mouse" }
    # The strip behind the pills keeps them readable on a light wallpaper.
    $shot = [Drawing.Bitmap]::new((Join-Path $Out "$name.png"))
    $edge = $shot.GetPixel(200, $top + 2)
    $shot.Dispose()
    if ($edge.R + $edge.G + $edge.B -gt 330) { throw "$name has no dark strip: $edge" }
    foreach ($pill in @(@(148, 'claude-1'), @(208, 'claude-2'), @(262, 'codex'), @(315, 'antigravity'), @(370, 'deepseek'))) {
        # Two steps, as a hand moves; a lone jump can count as no move.
        $null = [Fork.Input]::SetCursorPos($pill[0], $top + 13)
        Start-Sleep -Milliseconds 60
        $null = [Fork.Input]::SetCursorPos($pill[0] + 1, $top + 13)
        Start-Sleep -Milliseconds 1500
        Save-Screen "$name-$($pill[1])"
        if ((Get-CardPixels) -lt 60) { throw "$name $($pill[1]): no card under the mouse" }
    }
    $null = [Fork.Input]::SetCursorPos(900, 400)
    Start-Sleep 1
    if ((Get-CardPixels) -gt 20) { Save-Screen "$name-stuck"; throw "$name keeps its card after the mouse left" }
    $p.Refresh()
    if ($p.HasExited) { throw "$name closed by itself, exit code $($p.ExitCode)" }
    Stop-Process $p -Force; $p.WaitForExit()
    Write-Host "PASS $name opens and closes a card for every pill"
}
Remove-Item env:CODEXBAR_CONFIG, env:CODEXBAR_PROOF_MODE, env:CODEXBAR_SEED_USAGE_JSON, env:CODEXBAR_PROOF_WINDOW_ORIGIN

$p = Start-Process $Exe '--test-reset-reminder' -PassThru
$null = $p.Handle
Start-Sleep 2
Save-Screen 'toast'
$p.WaitForExit()
if ($p.ExitCode -ne 0) { throw "Windows refused the sample toast, exit code $($p.ExitCode)" }
Write-Host 'PASS Windows accepted the sample reminder'

# The hosted desktop is in Do Not Disturb, so no banner pops up. The toast has to
# be in the notification center instead: read it back, then open the center.
$read = @'
[Windows.UI.Notifications.ToastNotificationManager, Windows.UI.Notifications, ContentType = WindowsRuntime] | Out-Null
[Windows.UI.Notifications.ToastNotificationManager]::History.GetHistory('CodexBar') | ForEach-Object { $_.Content.GetXml() }
'@
$xml = (powershell.exe -NoProfile -Command $read) -join "`n"
Write-Host "Notification center holds: $xml"
[Fork.Input]::keybd_event(0x5B, 0, 0, [UIntPtr]::Zero)
[Fork.Input]::keybd_event(0x4E, 0, 0, [UIntPtr]::Zero)
[Fork.Input]::keybd_event(0x4E, 0, 2, [UIntPtr]::Zero)
[Fork.Input]::keybd_event(0x5B, 0, 2, [UIntPtr]::Zero)
Start-Sleep 4
Save-Screen 'notification-center'
if ($xml -notmatch 'Claude session reset soon' -or $xml -notmatch 'of the quota is still unused') {
    throw 'the sample reminder is not in the notification center'
}
Write-Host 'PASS the reminder is in the notification center'
