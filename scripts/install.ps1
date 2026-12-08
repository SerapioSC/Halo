# Builds Halo (release) and installs it for the current user.
#
#   %LOCALAPPDATA%\Programs\Halo\halo.exe          the "Halo" app / CLI
#   %LOCALAPPDATA%\Programs\Halo\halo-daemon.exe   the always-on daemon (tray icon)
#   "Halo" shortcuts on the Desktop and in the Start menu -> halo.exe
#
# Run it with gerar-app-halo.cmd (double-click) or:
#   powershell -NoProfile -ExecutionPolicy Bypass -File scripts\install.ps1

$ErrorActionPreference = 'Stop'
$repo = Split-Path -Parent $PSScriptRoot
$dest = Join-Path $env:LOCALAPPDATA 'Programs\Halo'
$built = Join-Path $repo 'target\release'

Write-Host '==> Building Halo (release). The first build takes a few minutes...'
Push-Location $repo
try {
    cargo build --workspace --release
    if ($LASTEXITCODE -ne 0) { throw 'cargo build failed (see the errors above).' }
} finally {
    Pop-Location
}

Write-Host '==> Stopping Halo if it is running...'
& (Join-Path $built 'halo.exe') stop | Out-Host
# Only the installed daemon: a dev daemon running from target\ is left alone.
$installedDaemon = Join-Path $dest 'halo-daemon.exe'
function Get-InstalledDaemon {
    Get-Process halo-daemon -ErrorAction SilentlyContinue | Where-Object { $_.Path -eq $installedDaemon }
}
$deadline = (Get-Date).AddSeconds(10)
while ((Get-InstalledDaemon) -and (Get-Date) -lt $deadline) {
    Start-Sleep -Milliseconds 200
}
$stuck = Get-InstalledDaemon
if ($stuck) {
    # Its files can't be replaced while it runs.
    Write-Host '    The old daemon did not exit by itself; closing it.'
    $stuck | Stop-Process -Force
    Start-Sleep -Milliseconds 500
}

Write-Host "==> Installing to $dest"
New-Item -ItemType Directory -Force -Path $dest | Out-Null
Copy-Item (Join-Path $built 'halo.exe'), (Join-Path $built 'halo-daemon.exe') -Destination $dest -Force
$app = Join-Path $dest 'halo.exe'
$daemon = Join-Path $dest 'halo-daemon.exe'

Write-Host '==> Creating "Halo" shortcuts (Desktop and Start menu)'
$shell = New-Object -ComObject WScript.Shell
foreach ($folder in @([Environment]::GetFolderPath('Desktop'), [Environment]::GetFolderPath('Programs'))) {
    $shortcut = $shell.CreateShortcut((Join-Path $folder 'Halo.lnk'))
    $shortcut.TargetPath = $app
    $shortcut.WorkingDirectory = $dest
    $shortcut.Description = 'Start Halo and show its status'
    $shortcut.Save()
}

# "Start with Windows" is only ever changed from the tray menu. If an entry from an older Halo
# build exists, point it at the installed daemon instead of a path that no longer works.
$runKey = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Run'
$current = (Get-ItemProperty -Path $runKey -Name Halo -ErrorAction SilentlyContinue).Halo
$wanted = '"' + $daemon + '"'
if ($current -and $current -ne $wanted) {
    Set-ItemProperty -Path $runKey -Name Halo -Value $wanted
    Write-Host "==> Start with Windows: $current -> $wanted"
}

Write-Host '==> Starting Halo'
& $app start | Out-Host
Write-Host ''
Write-Host 'Done. Open Halo any time from the "Halo" shortcut on your Desktop.'
