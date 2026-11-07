@echo off
rem Double-click to install rdm. Runs install.ps1 without changing the
rem PowerShell execution policy. Pass -Uninstall to remove it.
powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0install.ps1" %*
echo.
pause
