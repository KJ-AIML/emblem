# Emblem on Windows: Packaging & Release

This document covers how Windows builds of Emblem are packaged, installed, and published. It follows [Plan Decision 15](../plans/2026-11-24-emblem-p7-windows-plan.md) and ADR-001 rule **R9** (a dev build never touches a real profile).

## Binary properties (`apps/emblem`)

Release Windows binaries (`cargo build --release --locked -p emblem`) automatically include:

1. **GUI subsystem (`windows_subsystem = "windows"`):** `apps/emblem/src/main.rs` enables the Win32 GUI subsystem on release builds (`not(debug_assertions)`) so double-clicking `emblem.exe` never opens a console window. Debug builds keep the console subsystem for stderr logs.
2. **Embedded Win32 icon and `VERSIONINFO` (`apps/emblem/build.rs`):** On Windows targets, `build.rs` converts the single committed `assets/Emblem.icns` into a multi-size PNG-encoded `emblem.ico` (32, 64, 128, 256 px), generates a header-free `emblem.rc` (`ICON` ID 1 + `VERSIONINFO` matching `[workspace.package] version`), compiles it with Windows SDK `rc.exe`, and links `emblem.res` into the `emblem` binary. `RT_MANIFEST` is omitted because `gpui_windows` already embeds the DPI-aware manifest.
3. **Installed-app profile detection (`apps/emblem/src/world_args.rs`):** Under R9, a release executable resolves to `World::Real` (`%LOCALAPPDATA%\Emblem`) only when its path ends in `Emblem\emblem.exe` and contains no `target` directory component. Binaries in `target\release\`, `target\bench\Emblem\`, or stray copies in `Downloads\` run in world `dev` (`%LOCALAPPDATA%\Emblem (dev)`).

## Building release artifacts locally

From the repository root on Windows x64:

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File packaging\windows\build-release.ps1
```

Options:
- `-SkipBuild`: reuse an existing `target\release\emblem.exe` without rebuilding.
- `-NoInstaller`: skip Inno Setup even if `ISCC.exe` is installed.
- `-OutDir <path>`: write artifacts somewhere other than `dist\`.
- `-ReleaseTag <tag>`: GitHub pre-release tag used in release notes and the printed `gh release create` command (defaults to `v<version>-win-preview.1`, e.g. `v0.1.0-win-preview.1`).

The script performs these checks before producing output:
1. Confirms `cargo tree --locked -e features -p emblem` does not enable `bench-seed`, and runs `Test-InstallRegistry.ps1` (the installer leaves other apps' registry entries alone).
2. Builds `cargo build --release --locked -p emblem`.
3. Verifies the PE subsystem is `2` (`IMAGE_SUBSYSTEM_WINDOWS_GUI`), `ProductName` is `Emblem`, `ProductVersion` matches `Cargo.toml`, and the embedded icon extracts cleanly.
4. Packages `dist\Emblem-<version>-win-x64.zip` (top-level `Emblem\` folder containing `emblem.exe`, `Install-Emblem.cmd/.ps1`, `Uninstall-Emblem.cmd/.ps1`, `LICENSE`, `THIRD_PARTY_NOTICES.md`, `README.txt`) and enforces the `<= 20 MiB` ZIP size budget.
5. If **Inno Setup 6** (`ISCC.exe`) is installed (`winget install JRSoftware.InnoSetup`), compiles a single-file per-user native setup wizard `dist\Emblem-<version>-win-x64-setup.exe` from `packaging\windows\Emblem.iss`.
6. Generates `dist\SHA256SUMS.txt` and `dist\RELEASE-NOTES-<tag>.md`.

## End-user installation options

1. **Single-file Setup wizard (`Emblem-<version>-win-x64-setup.exe`, when compiled with Inno Setup 6):**
   - Per-user install (`PrivilegesRequired=lowest`) to `%LOCALAPPDATA%\Programs\Emblem`.
   - Checks Microsoft Edge WebView2 Runtime availability, creates Start Menu and optional Desktop shortcuts, registers in **Settings -> Installed apps**, and preserves `%LOCALAPPDATA%\Emblem` profile data across upgrades and uninstalls.
2. **Portable ZIP + built-in setup script (`Emblem-<version>-win-x64.zip`):**
   - Extract and double-click `Emblem\Install-Emblem.cmd` for the same per-user installation (no admin rights, clears Mark-of-the-Web, creates shortcuts, registers in **Settings -> Installed apps**), or run `Emblem\emblem.exe` directly as a portable copy.
   - Uninstall via **Settings -> Installed apps -> Emblem** or `Uninstall-Emblem.cmd` (profile data in `%LOCALAPPDATA%\Emblem` is preserved).

## Publishing a GitHub Release (owner-only)

Production releases, tags, and signing keys are human-only actions (`AGENTS.md`). Because `v0.1.0` is taken by the macOS release, Windows previews use a pre-release tag (`v0.1.0-win-preview.1` with `--prerelease`); GitHub's `releases/latest` skips pre-releases, so the macOS update feed is never touched.

After running `packaging\windows\build-release.ps1` and verifying the binary locally:

```powershell
# Example printed at the end of build-release.ps1:
gh release create v0.1.0-win-preview.1 `
  "dist\Emblem-0.1.0-win-x64.zip" `
  "dist\Emblem-0.1.0-win-x64-setup.exe" `
  "dist\SHA256SUMS.txt" `
  --prerelease `
  --title "Emblem v0.1.0-win-preview.1 (Windows Preview)" `
  --notes-file "dist\RELEASE-NOTES-v0.1.0-win-preview.1.md"
```

## SmartScreen & code signing

Until a Windows Authenticode certificate (or Azure Trusted Signing) is configured by the owner, Windows SmartScreen will show *"Windows protected your PC"* on first launch; users click **More info -> Run anyway**. Adding a signing step is an owner-only item.
