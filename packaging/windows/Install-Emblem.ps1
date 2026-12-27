#Requires -Version 5.1
<#
.SYNOPSIS
    Installs Emblem for the current Windows user (no administrator privileges required).

.DESCRIPTION
    Copies Emblem into %LOCALAPPDATA%\Programs\Emblem (so R9 recognizes it as an installed
    release using the real profile at %LOCALAPPDATA%\Emblem), clears Mark-of-the-Web, creates
    Start Menu and optional Desktop shortcuts, and registers a per-user uninstall entry in
    Windows Settings -> Installed apps.
#>
[CmdletBinding()]
param(
    [string]$SourceDir = '',
    [string]$InstallDir = '',
    [string]$StartMenuDir = '',
    [string]$DesktopDir = '',
    [string]$UninstallRegPath = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\Emblem',
    # Where the browser registration goes. Only the test changes it.
    [string]$SoftwareKey = 'HKCU:\Software',
    [switch]$DesktopShortcut,
    [switch]$NoDesktopShortcut,
    [switch]$NoLaunch,
    [switch]$Quiet,
    [switch]$SkipWebView2Check,
    [switch]$SkipBrowserRegistration
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrWhiteSpace($SourceDir)) {
    $SourceDir = if (-not [string]::IsNullOrWhiteSpace($PSScriptRoot)) {
        $PSScriptRoot
    } else {
        Split-Path -Parent $MyInvocation.MyCommand.Path
    }
}
if ([string]::IsNullOrWhiteSpace($InstallDir)) {
    $InstallDir = Join-Path $env:LOCALAPPDATA 'Programs\Emblem'
}
if ([string]::IsNullOrWhiteSpace($StartMenuDir)) {
    $StartMenuDir = Join-Path $env:APPDATA 'Microsoft\Windows\Start Menu\Programs'
}
if ([string]::IsNullOrWhiteSpace($DesktopDir)) {
    $DesktopDir = [Environment]::GetFolderPath('Desktop')
}

function Get-WebView2Version {
    $clientGuid = '{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}'
    $paths = @(
        "HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\$clientGuid",
        "HKLM:\SOFTWARE\Microsoft\EdgeUpdate\Clients\$clientGuid",
        "HKCU:\Software\Microsoft\EdgeUpdate\Clients\$clientGuid"
    )
    foreach ($regPath in $paths) {
        if (Test-Path -LiteralPath $regPath) {
            $item = Get-ItemProperty -LiteralPath $regPath -Name 'pv' -ErrorAction SilentlyContinue
            if ($null -ne $item -and -not [string]::IsNullOrWhiteSpace($item.pv) -and $item.pv -ne '0.0.0.0') {
                return [string]$item.pv
            }
        }
    }
    return $null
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
    Write-Host "Emblem is currently running from $InstallDir; asking it to close..." -ForegroundColor Yellow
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
    throw "Emblem is still running from '$resolvedTarget'. Please close Emblem and re-run Install-Emblem."
}

function New-Shortcut {
    param(
        [string]$LinkPath,
        [string]$TargetPath,
        [string]$WorkingDirectory,
        [string]$Description
    )
    $parent = Split-Path -Parent $LinkPath
    if (-not [string]::IsNullOrWhiteSpace($parent) -and -not (Test-Path -LiteralPath $parent)) {
        New-Item -ItemType Directory -Path $parent -Force | Out-Null
    }
    $shell = New-Object -ComObject WScript.Shell
    try {
        $lnk = $shell.CreateShortcut($LinkPath)
        $lnk.TargetPath = $TargetPath
        $lnk.WorkingDirectory = $WorkingDirectory
        $lnk.IconLocation = "$TargetPath,0"
        $lnk.Description = $Description
        $lnk.Save()
    } finally {
        $null = [System.Runtime.InteropServices.Marshal]::FinalReleaseComObject($shell)
    }
}

Write-Host ''
Write-Host '=== Emblem Setup (Windows x64, Per-User) ===' -ForegroundColor Cyan

$sourceExe = Join-Path $SourceDir 'emblem.exe'
if (-not (Test-Path -LiteralPath $sourceExe -PathType Leaf)) {
    throw "emblem.exe not found in '$SourceDir'. Extract the full Emblem ZIP before running setup."
}

$leafName = Split-Path -Leaf $InstallDir
if ($leafName -cne 'Emblem') {
    Write-Warning "InstallDir leaf is '$leafName' (expected 'Emblem'). Emblem only opens the real user profile when installed inside an 'Emblem' folder."
}

if (-not $SkipWebView2Check) {
    $wv2 = Get-WebView2Version
    if ($null -ne $wv2) {
        Write-Host "WebView2 Runtime : $wv2 (OK)" -ForegroundColor Green
    } else {
        $wv2Url = 'https://developer.microsoft.com/en-us/microsoft-edge/webview2/'
        Write-Warning 'Microsoft Edge WebView2 Runtime was not detected on this PC.'
        Write-Host "Emblem requires WebView2 Runtime to display web pages: $wv2Url" -ForegroundColor Yellow
        if (-not $Quiet) {
            $open = Read-Host 'Open the Microsoft WebView2 download page now? [Y/n]'
            if ([string]::IsNullOrWhiteSpace($open) -or $open -match '^[Yy]') {
                Start-Process $wv2Url
            }
        }
    }
}

$installedExe = Join-Path $InstallDir 'emblem.exe'
Stop-InstalledEmblem -TargetExe $installedExe

Write-Host "Installing to    : $InstallDir"
New-Item -ItemType Directory -Path $InstallDir -Force | Out-Null

$filesToCopy = @(
    'emblem.exe',
    'LICENSE',
    'THIRD_PARTY_NOTICES.md',
    'README.txt',
    'Uninstall-Emblem.ps1',
    'Uninstall-Emblem.cmd'
)

$resolvedSource = [System.IO.Path]::GetFullPath($SourceDir).TrimEnd('\')
$resolvedInstall = [System.IO.Path]::GetFullPath($InstallDir).TrimEnd('\')
$sameDir = ($resolvedSource -ieq $resolvedInstall)

function Copy-FileWithRetry {
    param(
        [string]$Source,
        [string]$Destination,
        [int]$Attempts = 15
    )
    for ($i = 1; $i -le $Attempts; $i++) {
        try {
            Copy-Item -LiteralPath $Source -Destination $Destination -Force
            return
        } catch [System.IO.IOException], [System.UnauthorizedAccessException] {
            if ($i -eq $Attempts) { throw }
            Start-Sleep -Milliseconds 200
        }
    }
}

foreach ($fileName in $filesToCopy) {
    $src = Join-Path $SourceDir $fileName
    if (Test-Path -LiteralPath $src -PathType Leaf) {
        if (-not $sameDir) {
            Copy-FileWithRetry -Source $src -Destination (Join-Path $InstallDir $fileName)
        }
    }
}

# Remove Mark-of-the-Web (Zone.Identifier) on extracted/copied files.
Get-ChildItem -LiteralPath $InstallDir -File | ForEach-Object {
    Unblock-File -LiteralPath $_.FullName -ErrorAction SilentlyContinue
}

$verInfo = (Get-Item -LiteralPath $installedExe).VersionInfo
$version = if (-not [string]::IsNullOrWhiteSpace($verInfo.ProductVersion)) {
    $verInfo.ProductVersion
} else {
    '0.1.0'
}

# Start Menu shortcut
$startMenuLink = Join-Path $StartMenuDir 'Emblem.lnk'
New-Shortcut -LinkPath $startMenuLink -TargetPath $installedExe -WorkingDirectory $InstallDir -Description 'Emblem Browser'
Write-Host "Start Menu       : $startMenuLink"

# Optional Desktop shortcut
$createDesktop = $false
if ($DesktopShortcut) {
    $createDesktop = $true
} elseif ($NoDesktopShortcut) {
    $createDesktop = $false
} elseif ($Quiet) {
    $createDesktop = $true
} else {
    $ans = Read-Host 'Create a Desktop shortcut? [Y/n]'
    $createDesktop = ([string]::IsNullOrWhiteSpace($ans) -or $ans -match '^[Yy]')
}

if ($createDesktop -and -not [string]::IsNullOrWhiteSpace($DesktopDir)) {
    $desktopLink = Join-Path $DesktopDir 'Emblem.lnk'
    New-Shortcut -LinkPath $desktopLink -TargetPath $installedExe -WorkingDirectory $InstallDir -Description 'Emblem Browser'
    Write-Host "Desktop shortcut : $desktopLink"
}

# Creates a registry key if it is not there. Never `New-Item -Force` on a registry key: it empties one
# that exists, and RegisteredApplications and OpenWithProgids hold the entries of other apps too.
function Add-RegistryKey {
    param([string]$Path)
    if (-not (Test-Path -LiteralPath $Path)) {
        New-Item -Path $Path -Force | Out-Null
    }
}

# Register per-user Apps & Features (Uninstall) entry
$totalBytes = (Get-ChildItem -LiteralPath $InstallDir -Recurse -File | Measure-Object -Property Length -Sum).Sum
$estimatedKb = [int][Math]::Ceiling(([double]$totalBytes) / 1024.0)
$uninstallPs1 = Join-Path $InstallDir 'Uninstall-Emblem.ps1'

Add-RegistryKey $UninstallRegPath
New-ItemProperty -Path $UninstallRegPath -Name 'DisplayName' -Value 'Emblem' -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'DisplayVersion' -Value $version -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'Publisher' -Value 'Emblem' -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'DisplayIcon' -Value "$installedExe,0" -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'InstallLocation' -Value $InstallDir -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'InstallDate' -Value (Get-Date -Format 'yyyyMMdd') -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'EstimatedSize' -Value $estimatedKb -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'NoModify' -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'NoRepair' -Value 1 -PropertyType DWord -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'URLInfoAbout' -Value 'https://github.com/KJ-AIML/emblem' -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'UninstallString' -Value "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$uninstallPs1`"" -PropertyType String -Force | Out-Null
New-ItemProperty -Path $UninstallRegPath -Name 'QuietUninstallString' -Value "powershell.exe -NoProfile -ExecutionPolicy Bypass -File `"$uninstallPs1`" -Quiet" -PropertyType String -Force | Out-Null

function Register-DefaultBrowser {
    param(
        [string]$ExePath,
        [string]$AppDir
    )
    $openCmd = "`"$ExePath`" -- `"%1`""
    $iconVal = "$ExePath,0"

    $clientKey = "$SoftwareKey\Clients\StartMenuInternet\Emblem"
    Add-RegistryKey "$clientKey\DefaultIcon"
    Add-RegistryKey "$clientKey\shell\open\command"
    Add-RegistryKey "$clientKey\Capabilities\Startmenu"
    Add-RegistryKey "$clientKey\Capabilities\URLAssociations"
    Add-RegistryKey "$clientKey\Capabilities\FileAssociations"

    Set-ItemProperty -Path $clientKey -Name '(Default)' -Value 'Emblem'
    Set-ItemProperty -Path "$clientKey\DefaultIcon" -Name '(Default)' -Value $iconVal
    Set-ItemProperty -Path "$clientKey\shell\open\command" -Name '(Default)' -Value "`"$ExePath`""
    New-ItemProperty -Path "$clientKey\Capabilities" -Name 'ApplicationName' -Value 'Emblem' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$clientKey\Capabilities" -Name 'ApplicationDescription' -Value 'A light, fast desktop browser' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$clientKey\Capabilities" -Name 'ApplicationIcon' -Value $iconVal -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$clientKey\Capabilities\Startmenu" -Name 'StartMenuInternet' -Value 'Emblem' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$clientKey\Capabilities\URLAssociations" -Name 'http' -Value 'EmblemURL' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$clientKey\Capabilities\URLAssociations" -Name 'https' -Value 'EmblemURL' -PropertyType String -Force | Out-Null
    foreach ($ext in @('.htm', '.html', '.xhtml', '.xht')) {
        New-ItemProperty -Path "$clientKey\Capabilities\FileAssociations" -Name $ext -Value 'EmblemHTML' -PropertyType String -Force | Out-Null
    }

    $urlKey = "$SoftwareKey\Classes\EmblemURL"
    Add-RegistryKey "$urlKey\DefaultIcon"
    Add-RegistryKey "$urlKey\Application"
    Add-RegistryKey "$urlKey\shell\open\command"
    Set-ItemProperty -Path $urlKey -Name '(Default)' -Value 'Emblem Web Link'
    New-ItemProperty -Path $urlKey -Name 'URL Protocol' -Value '' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path $urlKey -Name 'FriendlyTypeName' -Value 'Emblem Web Link' -PropertyType String -Force | Out-Null
    Set-ItemProperty -Path "$urlKey\DefaultIcon" -Name '(Default)' -Value $iconVal
    New-ItemProperty -Path "$urlKey\Application" -Name 'ApplicationName' -Value 'Emblem' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$urlKey\Application" -Name 'ApplicationDescription' -Value 'A light, fast desktop browser' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$urlKey\Application" -Name 'ApplicationIcon' -Value $iconVal -PropertyType String -Force | Out-Null
    Set-ItemProperty -Path "$urlKey\shell\open\command" -Name '(Default)' -Value $openCmd

    $htmlKey = "$SoftwareKey\Classes\EmblemHTML"
    Add-RegistryKey "$htmlKey\DefaultIcon"
    Add-RegistryKey "$htmlKey\Application"
    Add-RegistryKey "$htmlKey\shell\open\command"
    Set-ItemProperty -Path $htmlKey -Name '(Default)' -Value 'Emblem HTML Document'
    New-ItemProperty -Path $htmlKey -Name 'FriendlyTypeName' -Value 'Emblem HTML Document' -PropertyType String -Force | Out-Null
    Set-ItemProperty -Path "$htmlKey\DefaultIcon" -Name '(Default)' -Value $iconVal
    New-ItemProperty -Path "$htmlKey\Application" -Name 'ApplicationName' -Value 'Emblem' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$htmlKey\Application" -Name 'ApplicationDescription' -Value 'A light, fast desktop browser' -PropertyType String -Force | Out-Null
    New-ItemProperty -Path "$htmlKey\Application" -Name 'ApplicationIcon' -Value $iconVal -PropertyType String -Force | Out-Null
    Set-ItemProperty -Path "$htmlKey\shell\open\command" -Name '(Default)' -Value $openCmd

    foreach ($ext in @('.htm', '.html', '.xhtml', '.xht')) {
        $openWithKey = "$SoftwareKey\Classes\$ext\OpenWithProgids"
        Add-RegistryKey $openWithKey
        New-ItemProperty -Path $openWithKey -Name 'EmblemHTML' -Value '' -PropertyType String -Force | Out-Null
    }

    $appKey = "$SoftwareKey\Classes\Applications\emblem.exe"
    Add-RegistryKey "$appKey\SupportedTypes"
    Add-RegistryKey "$appKey\shell\open\command"
    New-ItemProperty -Path $appKey -Name 'FriendlyAppName' -Value 'Emblem' -PropertyType String -Force | Out-Null
    foreach ($ext in @('.htm', '.html', '.xhtml', '.xht')) {
        New-ItemProperty -Path "$appKey\SupportedTypes" -Name $ext -Value '' -PropertyType String -Force | Out-Null
    }
    Set-ItemProperty -Path "$appKey\shell\open\command" -Name '(Default)' -Value $openCmd

    $appPathsKey = "$SoftwareKey\Microsoft\Windows\CurrentVersion\App Paths\emblem.exe"
    Add-RegistryKey $appPathsKey
    Set-ItemProperty -Path $appPathsKey -Name '(Default)' -Value $ExePath
    New-ItemProperty -Path $appPathsKey -Name 'Path' -Value $AppDir -PropertyType String -Force | Out-Null

    $regAppsKey = "$SoftwareKey\RegisteredApplications"
    Add-RegistryKey $regAppsKey
    New-ItemProperty -Path $regAppsKey -Name 'Emblem' -Value 'Software\Clients\StartMenuInternet\Emblem\Capabilities' -PropertyType String -Force | Out-Null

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
}

if (-not $SkipBrowserRegistration) {
    Register-DefaultBrowser -ExePath $installedExe -AppDir $InstallDir
    Write-Host 'Default apps     : registered Emblem as a Windows web browser (Settings -> Apps -> Default apps)'
}

$profileDir = Join-Path $env:LOCALAPPDATA 'Emblem'
Write-Host ''
Write-Host "Emblem $version installed successfully." -ForegroundColor Green
Write-Host "Profile folder   : $profileDir (preserved across upgrades and uninstalls)"
Write-Host "Uninstall        : Settings -> Installed apps -> Emblem, or run Uninstall-Emblem.cmd"
Write-Host ''

if (-not $NoLaunch) {
    $launchNow = $true
    if (-not $Quiet) {
        $ans = Read-Host 'Launch Emblem now? [Y/n]'
        $launchNow = ([string]::IsNullOrWhiteSpace($ans) -or $ans -match '^[Yy]')
    }
    if ($launchNow) {
        Start-Process -FilePath $installedExe -WorkingDirectory $InstallDir
    }
}
