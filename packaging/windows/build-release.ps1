#Requires -Version 5.1
<#
.SYNOPSIS
    Builds and packages Emblem for Windows x64 into dist/.

.DESCRIPTION
    1. Reads [workspace.package] version from Cargo.toml.
    2. Verifies `bench-seed` is NOT enabled in `emblem`'s dependency graph.
    3. Builds `cargo build --release --locked -p emblem` (unless -SkipBuild is set).
    4. Verifies target\release\emblem.exe has:
       - PE Windows GUI subsystem (no black console window),
       - embedded VERSIONINFO matching Cargo.toml version,
       - embedded Win32 icon resource.
    5. Generates dist\Emblem.ico from assets\Emblem.icns.
    6. Stages dist\Emblem\ and zips dist\Emblem-<version>-win-x64.zip (checking <= 20 MB budget).
    7. If Inno Setup 6 (ISCC.exe) is installed, compiles dist\Emblem-<version>-win-x64-setup.exe.
    8. Writes dist\SHA256SUMS.txt and dist\RELEASE-NOTES-<tag>.md, and prints the exact
       human-run `gh release create <tag> ... --prerelease` command (default tag
       `v<version>-win-preview.1`, so Mac's `v<version>` / `releases/latest` feed is untouched;
       never publishes releases automatically).
#>
[CmdletBinding()]
param(
    [switch]$SkipBuild,
    [switch]$NoInstaller,
    [string]$OutDir = '',
    [string]$ReleaseTag = ''
)

Set-StrictMode -Version Latest
$ErrorActionPreference = 'Stop'

$repoRoot = (Resolve-Path (Join-Path $PSScriptRoot '..\..')).Path
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $repoRoot 'dist'
}

function Get-WorkspaceVersion {
    param([string]$CargoTomlPath)
    $inSection = $false
    foreach ($line in Get-Content -LiteralPath $CargoTomlPath) {
        $trimmed = $line.Trim()
        if ($trimmed -eq '[workspace.package]') {
            $inSection = $true
            continue
        }
        if ($inSection -and $trimmed.StartsWith('[')) {
            break
        }
        if ($inSection -and $trimmed -match '^version\s*=\s*"([^"]+)"') {
            return $Matches[1]
        }
    }
    throw "Could not find [workspace.package] version in $CargoTomlPath"
}

function Get-PeSubsystem {
    param([string]$ExePath)
    $bytes = [System.IO.File]::ReadAllBytes($ExePath)
    if ($bytes.Length -lt 0x40 -or $bytes[0] -ne 0x4D -or $bytes[1] -ne 0x5A) {
        throw "Not a valid MZ executable: $ExePath"
    }
    $peOffset = [BitConverter]::ToInt32($bytes, 0x3C)
    if ($peOffset + 0x5E -ge $bytes.Length) {
        throw "Truncated PE header: $ExePath"
    }
    $sig = [System.Text.Encoding]::ASCII.GetString($bytes, $peOffset, 4)
    if ($sig -ne "PE`0`0") {
        throw "Missing PE signature in $ExePath"
    }
    # Optional header starts at peOffset + 24; Subsystem field is at offset 68 (0x44) inside PE32 and PE32+.
    return [BitConverter]::ToUInt16($bytes, $peOffset + 24 + 68)
}

function Convert-IcnsToIco {
    param(
        [string]$IcnsPath,
        [string]$IcoPath
    )
    $icns = [System.IO.File]::ReadAllBytes($IcnsPath)
    if ($icns.Length -lt 8 -or [System.Text.Encoding]::ASCII.GetString($icns, 0, 4) -ne 'icns') {
        throw "Invalid ICNS header: $IcnsPath"
    }
    $pngMagic = [byte[]](0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A)
    $wanted = @(
        @{ Tag = 'ic11'; Dim = [byte]32 },
        @{ Tag = 'ic12'; Dim = [byte]64 },
        @{ Tag = 'ic07'; Dim = [byte]128 },
        @{ Tag = 'ic08'; Dim = [byte]0 }
    )
    $chunks = @{}
    $off = 8
    while ($off + 8 -le $icns.Length) {
        $tag = [System.Text.Encoding]::ASCII.GetString($icns, $off, 4)
        $szBytes = [byte[]]($icns[$off + 7], $icns[$off + 6], $icns[$off + 5], $icns[$off + 4])
        $sz = [BitConverter]::ToUInt32($szBytes, 0)
        if ($sz -lt 8 -or ($off + $sz) -gt $icns.Length) {
            break
        }
        $payloadLen = [int]($sz - 8)
        if ($payloadLen -ge 8) {
            $isPng = $true
            for ($i = 0; $i -lt 8; $i++) {
                if ($icns[$off + 8 + $i] -ne $pngMagic[$i]) {
                    $isPng = $false
                    break
                }
            }
            if ($isPng -and -not $chunks.ContainsKey($tag)) {
                $payload = New-Object byte[] $payloadLen
                [Array]::Copy($icns, $off + 8, $payload, 0, $payloadLen)
                $chunks[$tag] = $payload
            }
        }
        $off += [int]$sz
    }

    $entries = New-Object System.Collections.ArrayList
    foreach ($w in $wanted) {
        if ($chunks.ContainsKey($w.Tag)) {
            $null = $entries.Add(@{ Dim = $w.Dim; Bytes = $chunks[$w.Tag] })
        }
    }
    if ($entries.Count -eq 0) {
        throw "No PNG icon entries found in $IcnsPath"
    }

    $ms = New-Object System.IO.MemoryStream
    $bw = New-Object System.IO.BinaryWriter($ms)
    try {
        $bw.Write([uint16]0)
        $bw.Write([uint16]1)
        $bw.Write([uint16]$entries.Count)
        $dataOffset = [uint32](6 + (16 * $entries.Count))
        foreach ($e in $entries) {
            $bw.Write([byte]$e.Dim)
            $bw.Write([byte]$e.Dim)
            $bw.Write([byte]0)
            $bw.Write([byte]0)
            $bw.Write([uint16]1)
            $bw.Write([uint16]32)
            $bw.Write([uint32]$e.Bytes.Length)
            $bw.Write([uint32]$dataOffset)
            $dataOffset += [uint32]$e.Bytes.Length
        }
        foreach ($e in $entries) {
            $bw.Write([byte[]]$e.Bytes)
        }
        $bw.Flush()
        [System.IO.File]::WriteAllBytes($IcoPath, $ms.ToArray())
    } finally {
        $bw.Dispose()
        $ms.Dispose()
    }
}

function Find-Iscc {
    $onPath = Get-Command 'ISCC.exe' -ErrorAction SilentlyContinue
    if ($null -ne $onPath) {
        return $onPath.Source
    }
    $candidates = @(
        (Join-Path ${env:ProgramFiles(x86)} 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:ProgramFiles 'Inno Setup 6\ISCC.exe'),
        (Join-Path $env:LOCALAPPDATA 'Programs\Inno Setup 6\ISCC.exe'),
        (Join-Path $env:USERPROFILE 'AppData\Local\Programs\Inno Setup 6\ISCC.exe')
    )
    foreach ($c in $candidates) {
        if (-not [string]::IsNullOrWhiteSpace($c) -and (Test-Path -LiteralPath $c -PathType Leaf)) {
            return $c
        }
    }
    $regRoots = @(
        'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\SOFTWARE\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*',
        'HKLM:\SOFTWARE\Microsoft\Windows\CurrentVersion\Uninstall\*'
    )
    $inno = Get-ItemProperty $regRoots -ErrorAction SilentlyContinue |
        Where-Object { ($_.PSObject.Properties['DisplayName']) -and $_.DisplayName -like '*Inno Setup*' -and ($_.PSObject.Properties['InstallLocation']) -and -not [string]::IsNullOrWhiteSpace($_.InstallLocation) } |
        Select-Object -First 1
    if ($null -ne $inno) {
        $regCandidate = Join-Path $inno.InstallLocation 'ISCC.exe'
        if (Test-Path -LiteralPath $regCandidate -PathType Leaf) {
            return $regCandidate
        }
    }
    return $null
}

$version = Get-WorkspaceVersion -CargoTomlPath (Join-Path $repoRoot 'Cargo.toml')
if ([string]::IsNullOrWhiteSpace($ReleaseTag)) {
    $ReleaseTag = "v$version-win-preview.1"
}
Write-Host ''
Write-Host "=== Building Emblem $version ($ReleaseTag) for Windows x64 ===" -ForegroundColor Cyan

Push-Location $repoRoot
try {
    # 1. Verify bench-seed is NOT enabled in the shipped app.
    Write-Host '1/6 Checking dependency graph (no bench-seed)...'
    $treeOut = & cargo tree --locked -e features -p emblem 2>&1
    if ($LASTEXITCODE -ne 0) {
        throw "cargo tree failed:`n$($treeOut -join "`n")"
    }
    $treeText = $treeOut -join "`n"
    if ($treeText -notmatch 'emblem-store') {
        throw 'cargo tree output did not include emblem-store'
    }
    if ($treeText -match 'feature "bench-seed"') {
        throw 'Shipped app must not enable bench-seed feature'
    }

    # 2. Build release binary.
    $exePath = Join-Path $repoRoot 'target\release\emblem.exe'
    if (-not $SkipBuild) {
        Write-Host '2/6 Running cargo build --release --locked -p emblem...'
        & cargo build --release --locked -p emblem
        if ($LASTEXITCODE -ne 0) {
            throw "cargo build --release failed (exit $LASTEXITCODE)"
        }
    } else {
        Write-Host '2/6 Skipping cargo build (-SkipBuild)...'
    }

    if (-not (Test-Path -LiteralPath $exePath -PathType Leaf)) {
        throw "Release binary not found at $exePath"
    }

    # 3. Verify PE subsystem, version info, and embedded icon.
    Write-Host '3/6 Verifying PE subsystem, version metadata, and embedded icon...'
    $subsystem = Get-PeSubsystem -ExePath $exePath
    if ($subsystem -ne 2) {
        throw "Expected IMAGE_SUBSYSTEM_WINDOWS_GUI (2) for release emblem.exe, found $subsystem (would open a console window)"
    }
    $verInfo = (Get-Item -LiteralPath $exePath).VersionInfo
    if ($verInfo.ProductName -ne 'Emblem') {
        throw "Expected ProductName 'Emblem', found '$($verInfo.ProductName)'"
    }
    if (-not $verInfo.ProductVersion.StartsWith($version)) {
        throw "Expected ProductVersion starting with '$version', found '$($verInfo.ProductVersion)'"
    }
    Add-Type -AssemblyName System.Drawing
    $ico = [System.Drawing.Icon]::ExtractAssociatedIcon($exePath)
    if ($null -eq $ico -or $ico.Width -le 0) {
        throw 'Could not extract embedded Win32 icon from emblem.exe'
    }
    $icoSizeText = "$($ico.Width)x$($ico.Height)"
    $ico.Dispose()
    $exeSizeMb = [Math]::Round(((Get-Item -LiteralPath $exePath).Length / 1MB), 2)
    Write-Host "    emblem.exe : $exeSizeMb MiB | GUI subsystem=2 | ProductVersion=$($verInfo.ProductVersion) | Icon=$icoSizeText" -ForegroundColor Green

    # 4. Stage dist\Emblem\ and generate dist\Emblem.ico.
    Write-Host '4/6 Staging dist\Emblem\ and generating dist\Emblem.ico...'
    New-Item -ItemType Directory -Path $OutDir -Force | Out-Null
    $stageDir = Join-Path $OutDir 'Emblem'
    if (Test-Path -LiteralPath $stageDir) {
        Remove-Item -LiteralPath $stageDir -Recurse -Force
    }
    New-Item -ItemType Directory -Path $stageDir -Force | Out-Null

    $icoPath = Join-Path $OutDir 'Emblem.ico'
    Convert-IcnsToIco -IcnsPath (Join-Path $repoRoot 'assets\Emblem.icns') -IcoPath $icoPath

    Copy-Item -LiteralPath $exePath -Destination (Join-Path $stageDir 'emblem.exe') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'LICENSE') -Destination (Join-Path $stageDir 'LICENSE') -Force
    Copy-Item -LiteralPath (Join-Path $repoRoot 'THIRD_PARTY_NOTICES.md') -Destination (Join-Path $stageDir 'THIRD_PARTY_NOTICES.md') -Force
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Install-Emblem.cmd') -Destination (Join-Path $stageDir 'Install-Emblem.cmd') -Force
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Install-Emblem.ps1') -Destination (Join-Path $stageDir 'Install-Emblem.ps1') -Force
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Uninstall-Emblem.cmd') -Destination (Join-Path $stageDir 'Uninstall-Emblem.cmd') -Force
    Copy-Item -LiteralPath (Join-Path $PSScriptRoot 'Uninstall-Emblem.ps1') -Destination (Join-Path $stageDir 'Uninstall-Emblem.ps1') -Force

    $readmeText = @"
Emblem $version (Windows x64)
=============================

A light, fast desktop browser written in Rust (GPUI + WebView2).

Quick Install (Recommended, no admin rights required)
-----------------------------------------------------
1. Extract this entire ZIP archive.
2. Double-click Install-Emblem.cmd inside the Emblem folder.
   - Installs to %LOCALAPPDATA%\Programs\Emblem
   - Adds Start Menu and Desktop shortcuts
   - Registers Emblem in Windows Settings -> Installed apps

Portable Use
------------
Keep emblem.exe inside a folder named "Emblem" and launch emblem.exe directly.
(Running emblem.exe from a folder named "Emblem" opens your real profile at
%LOCALAPPDATA%\Emblem. Running from a folder outside "Emblem" uses the isolated
dev profile at %LOCALAPPDATA%\Emblem (dev).)

Requirements
------------
- Windows 10 (22H2+) or Windows 11 (x64)
- Microsoft Edge WebView2 Runtime (already preinstalled on Windows 11; if missing,
  Emblem shows a prompt with Microsoft's official download link)

Windows SmartScreen Note
------------------------
This release is currently unsigned. On first launch Windows SmartScreen may show
"Windows protected your PC". Click "More info" -> "Run anyway".

Uninstall
---------
Use Windows Settings -> Installed apps -> Emblem, or run Uninstall-Emblem.cmd.
Your profile data in %LOCALAPPDATA%\Emblem is preserved automatically.
"@
    Set-Content -LiteralPath (Join-Path $stageDir 'README.txt') -Value $readmeText -Encoding UTF8

    # 5. Package portable ZIP with top-level Emblem\ folder.
    Write-Host '5/6 Creating portable ZIP archive...'
    $zipName = "Emblem-$version-win-x64.zip"
    $zipPath = Join-Path $OutDir $zipName
    if (Test-Path -LiteralPath $zipPath) {
        Remove-Item -LiteralPath $zipPath -Force
    }
    Add-Type -AssemblyName System.IO.Compression.FileSystem
    [System.IO.Compression.ZipFile]::CreateFromDirectory(
        $stageDir,
        $zipPath,
        [System.IO.Compression.CompressionLevel]::Optimal,
        $true
    )

    $zipBytes = (Get-Item -LiteralPath $zipPath).Length
    $zipMiB = [Math]::Round(($zipBytes / 1MB), 2)
    $budgetBytes = 20 * 1024 * 1024
    if ($zipBytes -gt $budgetBytes) {
        throw "Portable ZIP size $zipMiB MiB exceeds 20 MiB budget!"
    }
    Write-Host "    $zipName : $zipMiB MiB <= 20 MiB budget (OK)" -ForegroundColor Green

    $artifacts = New-Object System.Collections.ArrayList
    $null = $artifacts.Add($zipPath)

    # Optional: compile Inno Setup 6 single-file Setup.exe if ISCC.exe is installed.
    $setupPath = $null
    if (-not $NoInstaller) {
        $iscc = Find-Iscc
        if ($null -ne $iscc) {
            Write-Host "    Found Inno Setup ($iscc); building single-file Setup.exe..."
            $issPath = Join-Path $PSScriptRoot 'Emblem.iss'
            & $iscc "/DAppVersion=$version" "/DStageDir=$stageDir" "/DIconFile=$icoPath" "/DOutDir=$OutDir" $issPath
            if ($LASTEXITCODE -ne 0) {
                throw "ISCC.exe failed (exit $LASTEXITCODE)"
            }
            $setupPath = Join-Path $OutDir "Emblem-$version-win-x64-setup.exe"
            if (Test-Path -LiteralPath $setupPath -PathType Leaf) {
                $setupMiB = [Math]::Round(((Get-Item -LiteralPath $setupPath).Length / 1MB), 2)
                Write-Host "    Emblem-$version-win-x64-setup.exe : $setupMiB MiB (OK)" -ForegroundColor Green
                $null = $artifacts.Add($setupPath)
            }
        } else {
            Write-Host '    Inno Setup 6 (ISCC.exe) not installed — skipped Setup.exe (install via: winget install JRSoftware.InnoSetup)' -ForegroundColor Yellow
        }
    }

    # 6. Compute SHA256SUMS.txt and draft release notes.
    Write-Host '6/6 Writing SHA256SUMS.txt and RELEASE-NOTES...'
    $sumLines = New-Object System.Collections.ArrayList
    foreach ($art in $artifacts) {
        $hash = (Get-FileHash -LiteralPath $art -Algorithm SHA256).Hash.ToLowerInvariant()
        $name = Split-Path -Leaf $art
        $null = $sumLines.Add("$hash  $name")
    }
    $sumsPath = Join-Path $OutDir 'SHA256SUMS.txt'
    Set-Content -LiteralPath $sumsPath -Value ($sumLines -join "`n") -Encoding ASCII

    $setupBullet = if ($null -ne $setupPath) {
        "- **Installer (recommended):** download ``Emblem-$version-win-x64-setup.exe`` and run the setup wizard (per-user install to ``%LOCALAPPDATA%\Programs\Emblem``, no admin rights needed)."
    } else {
        "- **Setup script (included in ZIP):** extract ``$zipName`` and double-click ``Install-Emblem.cmd`` (per-user install to ``%LOCALAPPDATA%\Programs\Emblem``, Start Menu + Desktop shortcuts, Windows Apps & Features uninstall entry, no admin rights needed)."
    }

    $notesPath = Join-Path $OutDir "RELEASE-NOTES-$ReleaseTag.md"
    $notesTemplate = @'
# Emblem {{TAG}} (Windows Preview)

Windows x64 preview pre-release of **Emblem {{VERSION}}** — a light, fast desktop browser built in Rust with GPUI and Microsoft Edge WebView2.

> **Pre-release notice:** Published under `{{TAG}}` as a GitHub pre-release so macOS `v{{VERSION}}` (`releases/latest`) and the macOS update feed are unaffected.

## Installation (Windows 10 22H2+ / Windows 11 x64)
{{SETUP_BULLET}}
- **Portable ZIP:** extract `{{ZIP_NAME}}` and run `Emblem\emblem.exe` directly.

> **SmartScreen note:** This preview binary is unsigned. Windows SmartScreen may show *"Windows protected your PC"* — choose **More info -> Run anyway**.
> **WebView2 requirement:** Preinstalled on Windows 11. If missing on Windows 10, Emblem displays a built-in prompt linking to Microsoft's official Evergreen WebView2 Runtime installer.

## What's included in this Windows preview
- **Core browsing & UI:** GPUI window with custom Windows caption buttons, Peel icon, Windows Emblem App Menu (`[Peel] Emblem ⌄` at top-left, plus compact Peel menu when sidebar is folded or tabs are on top) and 1-click Settings (`⚙`) button in the sidebar footer, first-run Welcome page, vertical tab sidebar, address bar with live suggestions overlay, Back / Forward / Reload, and standard PC shortcuts (`Ctrl+L`, `Ctrl+T`, `Ctrl+W`, `Ctrl+F`, `Ctrl+G`, `Ctrl+,`, `Alt+Left/Right`, `F5`).
- **Memory & tab lifecycle (R1):** Active / Background / Sleeping tab states, background tabs drop to WebView2 `LOW` memory target, session restore wakes only the selected tab, and Win32 low-memory pressure watcher (`LowMemoryResourceNotification`).
- **Crash recovery & error reporting (R5):** Renderer crash detection with one automatic reload, browser-process recovery, and `LoadFailed` notices while keeping the previous page intact.
- **Pop-ups, dialogs & schemes:** Gesture-gated pop-ups with per-site allow-list, non-blocking JS `alert`/`confirm`/`prompt`, HTTP Basic Auth, TLS certificate warnings (with loopback excuse and per-privacy "Visit anyway"), web permissions denied by default (R6), and external URI scheme confirmation (`mailto:`, etc.).
- **Profiles & Private tabs (R4/R9):** Isolated multi-profile WebView2 stores with profile erasure, disk-clean `InPrivate` tabs, and automatic world isolation for dev/test builds.
- **Page tools (preview minimum):** Native WebView2 Find on page (`Ctrl+F`, `Ctrl+G`, `Ctrl+Shift+G`, case-sensitive & whole-word toggles, match counts) and live Page Zoom (`Ctrl+=` / `Ctrl+-` / `Ctrl+0`).

## Measured Windows 11 baseline (release x64, 50-tab session)
- Cold start (median of 3): **278 ms** (target <= 300 ms)
- Own `emblem.exe` Private Working Set (50 tabs): **19.5 MiB** (target <= 70 MiB)
- Total tree Private Working Set (`emblem.exe` + WebView2 helpers, 50 tabs): **89.7 MiB** (target <= 1.5 GB)
- Idle CPU (30 s): WebView2 helpers **0.21%**; `emblem.exe` **1.41%** (upstream `gpui_windows` VSync repaint — tracked for follow-up)

## What's NOT included in this Windows preview yet
- Shield ad/tracker blocking (W3, #23)
- Password vault & Windows Hello autofill (W5, #25)
- Page tools beyond find & zoom: downloads, print, PDF, reading mode, DevTools (W4, #24)
- Script pipe / `emblem-bench` automation (W1b, #17)
- Split view / multi-window, browser extensions, and Windows auto-updater (W6 part 2, #26)
- Windows Authenticode code-signing certificate (SmartScreen warning is expected)

## SHA-256 Checksums
```text
{{CHECKSUMS}}
```
'@
    $notesText = $notesTemplate.
        Replace('{{TAG}}', $ReleaseTag).
        Replace('{{VERSION}}', $version).
        Replace('{{SETUP_BULLET}}', $setupBullet).
        Replace('{{ZIP_NAME}}', $zipName).
        Replace('{{CHECKSUMS}}', ($sumLines -join "`n"))
    Set-Content -LiteralPath $notesPath -Value $notesText -Encoding UTF8

    Write-Host ''
    Write-Host '=== Release artifacts ready in dist\ ===' -ForegroundColor Green
    foreach ($line in $sumLines) {
        Write-Host "  $line"
    }
    Write-Host "  Notes : $notesPath"
    Write-Host ''

    $uploadArgs = ($artifacts | ForEach-Object { "`"$_`"" }) -join ' '
    Write-Host 'Owner command to publish on GitHub (human-only step; pre-release keeps Mac releases/latest untouched):' -ForegroundColor Cyan
    Write-Host "  gh release create $ReleaseTag $uploadArgs `"$sumsPath`" --prerelease --title `"Emblem $ReleaseTag (Windows Preview)`" --notes-file `"$notesPath`""
    Write-Host ''
} finally {
    Pop-Location
}
