@echo off
rem Builds Halo and installs it with a "Halo" shortcut on the Desktop. Double-click to run.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0scripts\install.ps1"
echo.
pause
