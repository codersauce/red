# The trial, never to be merged: Red in real terminals on GitHub's Windows machines.
# trial/run.ps1 -Program red.exe -Folder OUT
param([Parameter(Mandatory)] [string] $Program, [Parameter(Mandatory)] [string] $Folder)
$ErrorActionPreference = 'Stop'
if (-not $env:CI) { throw 'only for machines in CI' }
New-Item -ItemType Directory -Force $Folder | Out-Null
$Folder = (Resolve-Path $Folder).Path
$Program = (Resolve-Path $Program).Path

Add-Type -AssemblyName System.Windows.Forms, System.Drawing
$picture = New-Object System.Drawing.Bitmap 400, 200
$canvas = [System.Drawing.Graphics]::FromImage($picture)
$canvas.Clear([System.Drawing.Color]::SteelBlue)
$canvas.FillEllipse([System.Drawing.Brushes]::Gold, 120, 20, 160, 160)
$picture.Save("$Folder\circle.png")
Set-Content "$Folder\page.md" "# A picture`n`n![a gold circle](circle.png)`n`nText below."

function Save-Screen([string] $name) {
    $size = [System.Windows.Forms.Screen]::PrimaryScreen.Bounds
    $screen = New-Object System.Drawing.Bitmap $size.Width, $size.Height
    [System.Drawing.Graphics]::FromImage($screen).CopyFromScreen(0, 0, 0, 0, $screen.Size)
    $screen.Save("$Folder\$name.png")
}

function Try-It([string] $name, [scriptblock] $start) {
    Write-Host "`n================ $name"
    $settings = Join-Path $env:RUNNER_TEMP "home-$name"
    New-Item -ItemType Directory -Force "$settings\red" | Out-Null
    Set-Content "$settings\red\config.toml" 'disable_ai = true'
    Set-Content "$settings\red\preferences.json" '{"last_seen_version":"0.17.0","welcome_completed":true}'
    $inside = "$Folder\$name.cmd"
    Set-Content $inside @"
@echo off
set XDG_CONFIG_HOME=$settings
set XDG_DATA_HOME=$settings
set XDG_STATE_HOME=$settings
set XDG_CACHE_HOME=$settings
set RED_TRIAL_REPORT=$Folder\$name.txt
cd /d $Folder
"$Program" page.md 2> "$Folder\$name.errors.txt"
"@
    try { & $start $inside } catch { Write-Host "::warning::$name can't start: $_"; return }
    $until = (Get-Date).AddSeconds(25)
    while (-not (Test-Path "$Folder\$name.txt") -and (Get-Date) -lt $until) { Start-Sleep -Milliseconds 300 }
    Start-Sleep 6
    try { Save-Screen $name } catch { Write-Host "no picture of the screen: $_" }
    if (Test-Path "$Folder\$name.txt") { Get-Content "$Folder\$name.txt" -TotalCount 80 | Write-Host }
    else { Write-Host "::warning::$name gave no report" }
    if (Test-Path "$Folder\$name.errors.txt") { Get-Content "$Folder\$name.errors.txt" | Write-Host }
    Get-Process red, WindowsTerminal, OpenConsole, mintty -ErrorAction SilentlyContinue | Stop-Process -Force
    Start-Sleep 1
}

Try-It 'console' { param($inside) Start-Process conhost.exe "cmd.exe /c $inside" }
foreach ($version in '1.18.10301.0', '1.25.3131.0') {
    $zip = Join-Path $env:RUNNER_TEMP "$version.zip"
    gh release download "v$version" -R microsoft/terminal -p "Microsoft.WindowsTerminal_${version}_x64.zip" -O $zip
    $place = Join-Path $env:RUNNER_TEMP "terminal-$version"
    Expand-Archive $zip $place
    $wt = (Get-ChildItem $place -Recurse -Filter WindowsTerminal.exe | Select-Object -First 1).FullName
    Try-It "terminal-$version" { param($inside) Start-Process $wt "-w new cmd.exe /c $inside" }.GetNewClosure()
}
$mintty = 'C:\Program Files\Git\usr\bin\mintty.exe'
Try-It 'git-bash' { param($inside) Start-Process $mintty "-t git-bash -e /usr/bin/bash --login -c `"cmd //c '$($inside.Replace('\','/'))'`"" }
exit 0
