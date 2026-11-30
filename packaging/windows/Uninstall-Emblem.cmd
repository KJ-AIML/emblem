@echo off
setlocal
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Uninstall-Emblem.ps1" %*
if errorlevel 1 (
    echo.
    echo Emblem uninstall did not complete.
    pause
    exit /b 1
)
