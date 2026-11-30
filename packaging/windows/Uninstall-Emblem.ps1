#Requires -Version 5.1
<#
.SYNOPSIS
    Uninstalls Emblem for the current Windows user while preserving user profile data.

.DESCRIPTION
    Removes the installed Emblem binaries (%LOCALAPPDATA%\Programs\Emblem), Start Menu and
    Desktop shortcuts pointing to that install, and the per-user Apps & Features registry entry.
    User profile data in %LOCALAPPDATA%\Emblem is intentionally preserved.
#>
[CmdletBinding()]
param(
    [string]$InstallDir = '',
    [string]$StartMenuDir = '',
    [string]$DesktopDir = '',
    [string]$UninstallRegPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Emblem',
    [switch]$Quiet,
    [switch]$SkipBrowserRegistration
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\Emblem'
}
if ([string]::IsNullOrWhiteSpace($StartMenuDir)) {
    $StartMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
}
if ([string]::IsNullOrWhiteSpace($DesktopDir)) {
    $DesktopDir = [Environment]::GetFolderPath('Desktop')
}

function Send-CloseToPidWindows {
    param([uint32]$ProcessId)
    if (-not ('EmblemWinClose' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class EmblemWinClose {
    public delegate bool EnumProc(IntPtr h, IntPtr l);
    [DllImport("user32.dll")] public static extern bool EnumWindows(EnumProc p, IntPtr l);
    [DllImport("user32.dll")] public static extern uint GetWindowThreadProcessId(IntPtr h, out uint pid);
    [DllImport("user32.dll")] public static extern bool IsWindowVisible(IntPtr h);
    [DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern int GetWindowTextLengthW(IntPtr h);
    [DllImport("user32.dll")] public static extern IntPtr GetWindowLongPtrW(IntPtr h, int nIndex);
    [DllImport("user32.dll")] public static extern bool PostMessageW(IntPtr h, uint msg, IntPtr w, IntPtr l);
}
'@
    }
    $GWL_EXSTYLE = -20
    $WS_EX_TOOLWINDOW = 0x80
    $WM_CLOSE = [uint32]0x0010
    $null = [EmblemWinClose]::EnumWindows({
        param($h, $l)
        $wpid = [uint32]0
        $null = [EmblemWinClose]::GetWindowThreadProcessId($h, [ref]$wpid)
        if ($wpid -eq $ProcessId -and [EmblemWinClose]::IsWindowVisible($h)) {
            $ex = [EmblemWinClose]::GetWindowLongPtrW($h, $GWL_EXSTYLE).ToInt64()
            $len = [EmblemWinClose]::GetWindowTextLengthW($h)
            if ((($ex -band $WS_EX_TOOLWINDOW) -eq 0) -and $len -gt 0) {
                $null = [EmblemWinClose]::PostMessageW($h, $WM_CLOSE, [IntPtr]::Zero, [IntPtr]::Zero)
            }
        }
        return $true
    }, [IntPtr]::Zero)
}

function Stop-InstalledEmblem {
    param([string]$TargetExe)
    $resolvedTarget = [System.IO.Path]::GetFullPath($TargetExe)
    $running = @(Get-Process -Name 'emblem' -ErrorAction SilentlyContinue | Where-Object {
        try {
            $null -ne $_.Path -and ([System.IO.Path]::GetFullPath($_.Path) -ieq $resolvedTarget)
        } catch {
            $false
        }
    })
    if ($running.Count -eq 0) {
        return
    }
    Write-Host "Closing running Emblem from $InstallDir..." -ForegroundColor Yellow
    foreach ($proc in $running) {
        try { Send-CloseToPidWindows -ProcessId ([uint32]$proc.Id) } catch {}
    }
    $deadline = (Get-Date).AddSeconds(8)
    while ((Get-Date) -lt $deadline) {
        $still = @($running | Where-Object { -not $_.HasExited })
        if ($still.Count -eq 0) {
            return
        }
        Start-Sleep -Milliseconds 250
    }
    throw "Emblem is still running from '$resolvedTarget'. Close Emblem and re-run Uninstall-Emblem."
}

function Remove-MatchingShortcut {
    param(
        [string]$LinkPath,
        [string]$ExpectedTarget
    )
    if (-not (Test-Path -LiteralPath $LinkPath -PathType Leaf)) {
        return
    }
    $shouldRemove = $false
    $shell = New-Object -ComObject WScript.Shell
    try {
        $lnk = $shell.CreateShortcut($LinkPath)
        if (-not [string]::IsNullOrWhiteSpace($lnk.TargetPath)) {
            $resolved = [System.IO.Path]::GetFullPath($lnk.TargetPath)
            if ($resolved -ieq [System.IO.Path]::GetFullPath($ExpectedTarget)) {
                $shouldRemove = $true
            }
        }
    } catch {
        $shouldRemove = $false
    } finally {
        $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell)
    }
    if ($shouldRemove) {
        Remove-Item -LiteralPath $LinkPath -Force
        Write-Host "Removed shortcut : $LinkPath"
    }
}

Write-Host ''
Write-Host '=== Emblem Uninstaller ===' -ForegroundColor Cyan

if (-not $Quiet) {
    $confirm = Read-Host "Uninstall Emblem from '$InstallDir'? (Your profile data will be kept) [y/N]"
    if ($confirm -notmatch '^[Yy]') {
        Write-Host 'Uninstall cancelled.'
        exit 0
    }
}

$installedExe = Join-Path $InstallDir 'emblem.exe'
Stop-InstalledEmblem -TargetExe $installedExe

# Move out of InstallDir before deleting it so the shell cwd does not lock the folder.
Set-Location -LiteralPath $env:TEMP

if (-not [string]::IsNullOrWhiteSpace($StartMenuDir)) {
    Remove-MatchingShortcut -LinkPath (Join-Path $StartMenuDir 'Emblem.lnk') -ExpectedTarget $installedExe
}
if (-not [string]::IsNullOrWhiteSpace($DesktopDir)) {
    Remove-MatchingShortcut -LinkPath (Join-Path $DesktopDir 'Emblem.lnk') -ExpectedTarget $installedExe
}

if (Test-Path -LiteralPath $UninstallRegPath) {
    Remove-Item -LiteralPath $UninstallRegPath -Recurse -Force
    Write-Host "Removed registry : $UninstallRegPath"
}

if (-not $SkipBrowserRegistration) {
    $regAppsKey = 'HKCU:\Software\RegisteredApplications'
    if (Test-Path -LiteralPath $regAppsKey) {
        Remove-ItemProperty -LiteralPath $regAppsKey -Name 'Emblem' -ErrorAction SilentlyContinue
    }
    foreach ($ext in @('.htm', '.html', '.xhtml', '.xht')) {
        $openWithKey = "HKCU:\Software\Classes\$ext\OpenWithProgids"
        if (Test-Path -LiteralPath $openWithKey) {
            Remove-ItemProperty -LiteralPath $openWithKey -Name 'EmblemHTML' -ErrorAction SilentlyContinue
        }
    }
    foreach ($browserKey in @(
        'HKCU:\Software\Clients\StartMenuInternet\Emblem',
        'HKCU:\Software\Classes\EmblemURL',
        'HKCU:\Software\Classes\EmblemHTML',
        'HKCU:\Software\Classes\Applications\emblem.exe',
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\App Paths\emblem.exe'
    )) {
        if (Test-Path -LiteralPath $browserKey) {
            Remove-Item -LiteralPath $browserKey -Recurse -Force
        }
    }
    if (-not ('EmblemShellNotify' -as [type])) {
        Add-Type -TypeDefinition @'
using System;
using System.Runtime.InteropServices;
public static class EmblemShellNotify {
    [DllImport("shell32.dll")]
    public static extern void SHChangeNotify(uint wEventId, uint uFlags, IntPtr dwItem1, IntPtr dwItem2);
}
'@
    }
    [EmblemShellNotify]::SHChangeNotify([uint32]0x08000000, [uint32]0x0000, [IntPtr]::Zero, [IntPtr]::Zero)
    Write-Host 'Removed default-browser registration'
}

if (Test-Path -LiteralPath $InstallDir) {
    for ($i = 1; $i -le 15; $i++) {
        try {
            Remove-Item -LiteralPath $InstallDir -Recurse -Force
            break
        } catch [System.IO.IOException], [System.UnauthorizedAccessException] {
            if ($i -eq 15) { throw }
            Start-Sleep -Milliseconds 200
        }
    }
    Write-Host "Removed folder   : $InstallDir"
}

$profileDir = Join-Path $env:LOCALAPPDATA 'Emblem'
Write-Host ''
Write-Host 'Emblem has been uninstalled.' -ForegroundColor Green
Write-Host "Your profile data was kept at: $profileDir"
Write-Host 'Delete that folder manually if you want to remove saved settings, bookmarks, and history.'
Write-Host ''
