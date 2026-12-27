#Requires -Version 5.1
<#
.SYNOPSIS
    Checks that Install-Emblem.ps1 leaves what other apps wrote in the shared registry keys alone.

.DESCRIPTION
    Runs the real installer twice (a first install and an upgrade) with a stand-in emblem.exe, temp
    folders, and a throwaway registry key in place of HKCU:\Software. The user's own registration,
    shortcuts and profile are not touched. build-release.ps1 runs it before it packages.
#>
[CmdletBinding()]
param([string]$Installer = (Join-Path $PSScriptRoot 'Install-Emblem.ps1'))

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$id = [Guid]::NewGuid().ToString('N')
$root = "HKCU:\Software\EmblemInstallTest-$id"
$temp = Join-Path $env:TEMP "EmblemInstallTest-$id"
$failed = @()
try {
    $source = Join-Path $temp 'source'
    New-Item -ItemType Directory -Path $source -Force | Out-Null
    Set-Content -LiteralPath (Join-Path $source 'emblem.exe') -Value 'stand-in' -Encoding ASCII

    # The keys every app shares, with another app's entry in each.
    $extensions = @('.htm', '.html', '.xhtml', '.xht')
    $shared = @{ "$root\RegisteredApplications" = 'Emblem' }
    foreach ($ext in $extensions) { $shared["$root\Classes\$ext\OpenWithProgids"] = 'EmblemHTML' }
    foreach ($key in $shared.Keys) {
        New-Item -Path $key -Force | Out-Null
        New-ItemProperty -Path $key -Name 'OtherApp' -Value 'theirs' -PropertyType String | Out-Null
        New-Item -Path "$key\OtherAppKey" | Out-Null
    }

    foreach ($round in @('first install', 'upgrade')) {
        & $Installer -SourceDir $source -InstallDir (Join-Path $temp 'Emblem') `
            -StartMenuDir (Join-Path $temp 'menu') -DesktopDir (Join-Path $temp 'desktop') `
            -SoftwareKey $root -UninstallRegPath "$root\Uninstall\Emblem" `
            -Quiet -NoLaunch -NoDesktopShortcut -SkipWebView2Check 6> $null
        foreach ($key in $shared.Keys) {
            $names = @((Get-Item -LiteralPath $key).Property)
            if ($names -notcontains 'OtherApp') { $failed += "${round}: another app's value is gone from $key" }
            if (-not (Test-Path -LiteralPath "$key\OtherAppKey")) { $failed += "${round}: another app's key is gone from $key" }
            if ($names -notcontains $shared[$key]) { $failed += "${round}: Emblem is not in $key" }
        }
        $command = (Get-ItemProperty -LiteralPath "$root\Classes\EmblemURL\shell\open\command").'(default)'
        $expected = '"{0}" -- "%1"' -f (Join-Path $temp 'Emblem\emblem.exe')
        if ($command -cne $expected) { $failed += "${round}: the link command is $command" }
    }
} finally {
    if (Test-Path -LiteralPath $root) { Remove-Item -LiteralPath $root -Recurse -Force }
    if (Test-Path -LiteralPath $temp) { Remove-Item -LiteralPath $temp -Recurse -Force }
}

if ($failed.Count -gt 0) {
    throw ("Install-Emblem.ps1 registry test FAILED:`n  " + ($failed -join "`n  "))
}
Write-Host 'Install-Emblem.ps1 registry test: ok'
