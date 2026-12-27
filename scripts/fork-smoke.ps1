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
Test-Window 'settings-notifications' @{ CODEXBAR_SEED_USAGE_JSON = $seedFile; CODEXBAR_PROOF_MODE = 'settings:notifications' }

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
