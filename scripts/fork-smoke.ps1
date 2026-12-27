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

# Session resets in 2 h 10 min, weekly in 3 days.
$seed = Get-Content (Join-Path $PSScriptRoot '..\apps\desktop-gpui\eval\seed3.json') -Raw | ConvertFrom-Json
foreach ($p in $seed) {
    foreach ($w in @($p.primary, $p.secondary) | Where-Object { $_ }) {
        $at = if ($w.windowMinutes -eq 300) { (Get-Date).AddMinutes(130) } else { (Get-Date).AddDays(3) }
        $w.resetsAt = $at.ToUniversalTime().ToString('yyyy-MM-ddTHH:mm:ssZ')
    }
}
$seedFile = Join-Path $env:TEMP 'fork-seed.json'
ConvertTo-Json $seed -Depth 20 | Set-Content $seedFile -Encoding utf8NoBOM

function Test-Window([string]$Name, [hashtable]$Vars) {
    foreach ($k in $Vars.Keys) { Set-Item "env:$k" $Vars[$k] }
    $err = Join-Path $Out "$Name.err.log"
    $p = Start-Process $Exe -PassThru -RedirectStandardError $err
    Start-Sleep 20
    Save-Screen $Name
    $p.Refresh()
    $alive = -not $p.HasExited
    if ($alive) { Stop-Process $p -Force; $p.WaitForExit() }
    foreach ($k in $Vars.Keys) { Remove-Item "env:$k" }
    if (-not $alive) { throw "$Name closed by itself, exit code $($p.ExitCode)" }
    Write-Host "PASS $Name stays open"
}

Test-Window 'flyout' @{ CODEXBAR_SEED_USAGE_JSON = $seedFile; CODEXBAR_PROOF_WINDOW_ORIGIN = '40,20' }
foreach ($id in 'claude', 'cursor') {
    Test-Window "settings-$id" @{ CODEXBAR_SEED_USAGE_JSON = $seedFile; CODEXBAR_PROOF_MODE = "settings:providers:$id" }
}
Test-Window 'settings-notifications' @{ CODEXBAR_SEED_USAGE_JSON = $seedFile; CODEXBAR_PROOF_MODE = 'settings:notifications' }

$p = Start-Process $Exe '--test-reset-reminder' -PassThru
$null = $p.Handle
Start-Sleep 2
Save-Screen 'toast'
$p.WaitForExit()
if ($p.ExitCode -ne 0) { throw "Windows refused the sample toast, exit code $($p.ExitCode)" }
Write-Host 'PASS Windows accepted the sample reminder'
