@echo off
setlocal
powershell.exe -NoProfile -ExecutionPolicy Bypass -File "%~dp0Install-Emblem.ps1" %*
if errorlevel 1 (
    echo.
    echo Emblem installation did not complete.
    pause
    exit /b 1
)
