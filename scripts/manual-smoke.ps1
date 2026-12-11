<#
.SYNOPSIS
    Aureola's manual smoke tests: the #[ignore]d tests that touch the real PC, the network or
    Windows itself (screenshots, Task Scheduler, Open-Meteo, real Gemini voice).

.DESCRIPTION
    Nothing runs without an explicit switch. Run it from your own terminal in a normal shell,
    from the repo root — never from an MSIX-packaged assistant shell, which sees a virtualized
    AppData and would launch the wrong Aureola (see AGENTS.md). With no switch it only lists what
    exists and where the written checklist lives (docs/MANUAL_SMOKE.md).

    The window scenarios that need a human (a reminder firing while Aureola is closed, attachments
    in the real window, watch notices, voice) are in docs/MANUAL_SMOKE.md; this script covers
    the parts a test can check by itself.

.PARAMETER All
    Screenshots, health, media, scheduler and (with a city) weather. Not Preview (slow release
    build) and not Voice (spends real API quota).

.PARAMETER City
    For -Weather: the city as "City, State" (sets AUREOLA_CITY), e.g. 'Capivari de Baixo, SC'.

.PARAMETER ShotPid / ShotHwnd
    For -Screenshots: also take a real program's window (by process id) or a window (by handle).

.PARAMETER PreviewDir
    Scratch folder for -Preview (AUREOLA_PREVIEW_TEST); the preview pictures are left there.

.PARAMETER TestWav / SpeechOut
    For -Voice: a .wav to transcribe (AUREOLA_TEST_WAV) and where to write the spoken .wav
    (AUREOLA_TEST_OUT). -Voice talks to the real Gemini with your key and spends quota on purpose.

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -All -City 'Capivari de Baixo, SC'

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -Preview

.EXAMPLE
    powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -Voice -TestWav .\teste.wav -SpeechOut .\voz.wav
#>
[CmdletBinding()]
param(
    [switch]$Screenshots,
    [switch]$Weather,
    [switch]$Health,
    [switch]$Media,
    [switch]$Scheduler,
    [switch]$Preview,
    [switch]$Voice,
    [switch]$All,
    [string]$City,
    [string]$ShotPid,
    [string]$ShotHwnd,
    [string]$PreviewDir = (Join-Path $env:TEMP 'aureola-preview-smoke'),
    [string]$TestWav,
    [string]$SpeechOut
)

$ErrorActionPreference = 'Continue'
$env:CARGO_INCREMENTAL = '0'
$env:CARGO_PROFILE_DEV_DEBUG = '0'

$results = [System.Collections.Generic.List[object]]::new()

function Invoke-Smoke([string]$Name, [string[]]$CargoArgs) {
    Write-Host "`n=== $Name ===" -ForegroundColor Cyan
    & cargo @CargoArgs
    $ok = $LASTEXITCODE -eq 0
    $results.Add([PSCustomObject]@{ Name = $Name; Ok = $ok })
    if (-not $ok) { Write-Host "FAILED: $Name" -ForegroundColor Red }
}

function Skip-Smoke([string]$Name, [string]$Why) {
    Write-Host "`n=== $Name ===" -ForegroundColor Yellow
    Write-Host "Skipped: $Why" -ForegroundColor Yellow
    $results.Add([PSCustomObject]@{ Name = $Name; Ok = $false })
}

if ($All) {
    $Screenshots = $true
    $Health = $true
    $Media = $true
    $Scheduler = $true
    if ($City -or $env:AUREOLA_CITY) { $Weather = $true }
}

if (-not ($Screenshots -or $Weather -or $Health -or $Media -or $Scheduler -or $Preview -or $Voice)) {
    Write-Host "Aureola manual smoke tests. Nothing ran: pass a switch, e.g."
    Write-Host "  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -All -City 'Capivari de Baixo, SC'"
    Write-Host "  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -Preview        (builds a release, slow)"
    Write-Host "  powershell -NoProfile -ExecutionPolicy Bypass -File scripts\manual-smoke.ps1 -Voice -TestWav .\teste.wav   (spends real Gemini quota)"
    Write-Host ""
    Write-Host "Full checklist (including the window scenarios a human must see): docs/MANUAL_SMOKE.md"
    exit 0
}

if ($Health) {
    Invoke-Smoke 'PC health report (real PC, read-only)' @('test', '-p', 'aureola-agent', '--lib', 'a_real_report', '--', '--ignored', '--nocapture')
}

if ($Weather) {
    if ($City) { $env:AUREOLA_CITY = $City }
    if ($env:AUREOLA_CITY) {
        Invoke-Smoke 'Weather from Open-Meteo (real network)' @('test', '-p', 'aureola-agent', '--lib', 'real_weather', '--', '--ignored', '--nocapture')
    } else {
        Skip-Smoke 'Weather from Open-Meteo' "no city: pass -City 'City, State' or set AUREOLA_CITY"
    }
}

if ($Media) {
    Invoke-Smoke 'Now-playing media (real PC, read-only)' @('test', '-p', 'aureola-tools', '--lib', 'media_now_for_real', '--', '--ignored', '--nocapture')
}

if ($Screenshots) {
    Invoke-Smoke 'Screenshot of the real screen' @('test', '-p', 'aureola-tools', '--lib', 'a_real_screen', '--', '--ignored', '--nocapture')
    if ($ShotPid) {
        $env:AUREOLA_SHOT_PID = $ShotPid
        Invoke-Smoke 'Screenshot of a real program window' @('test', '-p', 'aureola-tools', '--lib', 'a_real_program', '--', '--ignored', '--nocapture')
    } else {
        Write-Host "(program window skipped: pass -ShotPid <pid> to include it)"
    }
    if ($ShotHwnd) {
        $env:AUREOLA_SHOT_HWND = $ShotHwnd
        Invoke-Smoke 'Screenshot of a real window by handle' @('test', '-p', 'aureola-tools', '--lib', 'a_real_window', '--', '--ignored', '--nocapture')
    } else {
        Write-Host "(window by handle skipped: pass -ShotHwnd <hwnd> to include it)"
    }
    # The tests leave their PNGs in %TEMP% by design; the smoke run only needs the proof they worked.
    Get-ChildItem -Path $env:TEMP -Filter 'aureola-shot-*.png' -ErrorAction SilentlyContinue |
        ForEach-Object { Write-Host "removing test picture $($_.FullName)"; Remove-Item $_.FullName -Force }
}

if ($Scheduler) {
    Write-Host "`nThis creates a real scheduled task (\Aureola\Lembrete-teste, in 2030) and removes it;" -ForegroundColor Yellow
    Write-Host "if anything goes wrong the script deletes it again at the end." -ForegroundColor Yellow
    try {
        Invoke-Smoke 'Task Scheduler round-trip (real task)' @('test', '-p', 'aureola-app', 'a_real_task', '--', '--ignored', '--nocapture')
    } finally {
        & schtasks /Delete /TN '\Aureola\Lembrete-teste' /F 2>$null | Out-Null
    }
}

if ($Preview) {
    Write-Host "`nThis builds the release and opens a preview of it (slow, a few minutes)." -ForegroundColor Yellow
    $env:AUREOLA_PREVIEW_TEST = $PreviewDir
    Invoke-Smoke "Self-upgrade preview (scratch: $PreviewDir)" @('test', '-p', 'aureola-app', 'a_real_preview', '--', '--ignored', '--nocapture')
    Write-Host "Preview pictures are in $PreviewDir (left there on purpose, for inspection)."
}

if ($Voice) {
    Write-Host "`nVOICE talks to the real Gemini with your key and spends quota on purpose." -ForegroundColor Red
    if ($TestWav) {
        $env:AUREOLA_TEST_WAV = $TestWav
        Invoke-Smoke 'Gemini dictation (real key)' @('test', '-p', 'aureola-app', 'real_dictation', '--', '--ignored', '--nocapture')
    } else {
        Skip-Smoke 'Gemini dictation (real key)' 'pass -TestWav <file.wav> to include it'
    }
    if ($SpeechOut) { $env:AUREOLA_TEST_OUT = $SpeechOut }
    Invoke-Smoke 'Gemini speech (real key)' @('test', '-p', 'aureola-app', 'real_speech', '--', '--ignored', '--nocapture')
}

Write-Host "`n=== Summary ===" -ForegroundColor Cyan
$failed = 0
foreach ($r in $results) {
    if ($r.Ok) { Write-Host "ok    $($r.Name)" } else { Write-Host "FAIL  $($r.Name)" -ForegroundColor Red; $failed++ }
}
if ($failed -gt 0) { exit 1 }
