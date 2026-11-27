# 2026-11-27: P7 W6 (part 1) — Windows Setup, Embedded Exe Resources, and Release Packaging

Branch `win/w6-setup` from `main` `7d1cba1` (after W1 PR #35 merged). Plan: `docs/plans/2026-11-24-emblem-p7-windows-plan.md` (Decision 15, W6 packaging half, Issue #26) and ADR-001 rule R9.

Machine: Windows 11 Home 26300, `x86_64` (`AMD64`), WebView2 runtime `158.0.4370.45`, Windows SDK `10.0.26100.0` (`rc.exe` + `fxc.exe`), Visual Studio 2022 Community MSVC `14.44.35207`, `rustc 1.99.0`, `cargo-deny 0.20.2`.

## What landed

- **Windows release binary fixes (`apps/emblem`, shared commit):**
  - `apps/emblem/src/main.rs`: added `#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]` so release builds open as native GUI windows without spawning a console window (debug builds retain console stderr).
  - `apps/emblem/src/world_args.rs`: extended `is_installed_app` (with unit tests written first) so installed Windows release executables (`<dir>\Emblem\emblem.exe` with no `target` path component, case-insensitive on `emblem.exe` and `target`) resolve to `World::Real` (`%LOCALAPPDATA%\Emblem`), while `target\release\emblem.exe`, `target\bench\Emblem\emblem.exe`, stray copies in `Downloads\`, and lowercase repo-root `emblem\emblem.exe` stay in world `dev` (R9). All existing macOS tests remain untouched and green.
  - `apps/emblem/build.rs`: pure-std, zero-extra-crate, zero-`unsafe` build script. On Windows targets (`CARGO_CFG_TARGET_OS == "windows"`), converts `assets/Emblem.icns` (`ic11` 32 px, `ic12` 64 px, `ic07` 128 px, `ic08` 256 px PNG chunks) into a Vista+ PNG-encoded `emblem.ico`, generates a header-free `emblem.rc` (`1 ICON` + `1 VERSIONINFO` matching `CARGO_PKG_VERSION`, omitting `RT_MANIFEST` because `gpui_windows` already embeds it), locates Windows SDK `rc.exe` automatically, and links `emblem.res` into the `emblem` binary (`cargo::rustc-link-arg-bin=emblem=...`). Returns immediately on non-Windows targets with zero warnings.
- **Windows setup & release packager (`packaging/windows/` + `docs/emblem/windows-release.md`):**
  - `packaging/windows/Install-Emblem.ps1` + `Install-Emblem.cmd`: zero-dependency per-user Windows installer (`%LOCALAPPDATA%\Programs\Emblem`, no admin rights required). Verifies WebView2 Runtime, gracefully closes a running installed Emblem instance via Win32 `EnumWindows` + `WM_CLOSE` (skipping `WS_EX_TOOLWINDOW`/untitled IME overlays), retries transient Windows executable handle-release locks, unblocks Mark-of-the-Web, creates Start Menu and optional Desktop `.lnk` shortcuts using the embedded icon, registers per-user **Settings -> Installed apps** (`HKCU\...\Uninstall\Emblem`), and preserves `%LOCALAPPDATA%\Emblem` across upgrades.
  - `packaging/windows/Uninstall-Emblem.ps1` + `Uninstall-Emblem.cmd`: graceful per-user uninstaller removing the install directory, matching shortcuts, and `HKCU` Uninstall entry while intentionally preserving `%LOCALAPPDATA%\Emblem` profile data.
  - `packaging/windows/Emblem.iss`: Inno Setup 6 script (`PrivilegesRequired=lowest`, `{localappdata}\Programs\Emblem`, WebView2 Runtime check, Start Menu + Desktop shortcut tasks) producing `Emblem-<version>-win-x64-setup.exe` automatically whenever `ISCC.exe` is installed.
  - `packaging/windows/build-release.ps1`: local release packager enforcing no `bench-seed` feature, building release `emblem.exe`, verifying PE GUI subsystem (`2`), `VERSIONINFO`, and embedded icon, generating `dist\Emblem.ico`, staging `dist\Emblem\`, zipping `dist\Emblem-<version>-win-x64.zip` (`<= 20 MiB` budget), optionally running `ISCC.exe`, generating `dist\SHA256SUMS.txt` and `dist\RELEASE-NOTES-v<version>.md`, and printing the owner-only `gh release create` command.
  - `docs/emblem/windows-release.md`: Windows packaging, installation, SmartScreen, and owner release guide.
- **Zero gate files edited** (`xtask/**`, root `Cargo.toml`, `clippy.toml`, `deny.toml`, `.github/**`, `scripts/**`, `docs/decisions/**` untouched; zero new `#[allow(`).

## Numbers

- **`scripts/ci-local.ps1` (`ci-local: ok`):**
  - `cargo fmt --all --check`: ok
  - `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`: ok (`11.47s`)
  - `cargo xtask verify`: `layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `tests ok` (**2,599 passed; 0 failed; 2 ignored** — +2 new Windows `world_args` tests), `commands-complete ok`
  - `cargo deny check licenses bans`: `bans ok, licenses ok`
- **Release build & packaging (`packaging\windows\build-release.ps1`):**
  - `target\release\emblem.exe`: **23.68 MiB**, PE subsystem = `2` (`IMAGE_SUBSYSTEM_WINDOWS_GUI`), `ProductName = Emblem`, `ProductVersion = 0.1.0`, embedded Win32 icon `32x32` (32/64/128/256 px PNG entries).
  - `dist\Emblem-0.1.0-win-x64.zip`: **8.86 MiB** (`<= 20 MiB` budget).
  - SHA-256: `a3634af1925972b84f1834b3c33e78ea80ef57f971ad1b1aaef19803f4b1c16d`.
- **End-to-end sandbox verification (`Install-Emblem.ps1` -> live release -> upgrade while running -> uninstall while running):**
  - Fresh install verified WebView2 `158.0.4370.45`, Start Menu + Desktop `.lnk` targets and icon locations, and `HKCU` Uninstall registry metadata (`EstimatedSize = 25204 KB`).
  - Live release launch (`--world setupsmoke`) created visible `"Emblem"` HWND (`ICON_BIG` and `ICON_SMALL` non-zero) with no console window and created `emblem.redb` / `emblem.pid` / `WebView2`.
  - Live upgrade-while-running gracefully closed Emblem (`ExitCode = 0`, `emblem.pid` removed) and overwrote files cleanly.
  - Live uninstall-while-running gracefully closed Emblem (`ExitCode = 0`), removed the install directory, both shortcuts, and the Uninstall registry key, and preserved profile data.
  - Sandbox test caught and fixed 3 real Windows 11 edge cases before shipping: PowerShell 5.1 `$PSScriptRoot` empty inside `param()` defaults, `.NET Process.CloseMainWindow()` targeting `UAC_InputIndicatorOverlayWnd` instead of `"Emblem"`, and a ~100 ms kernel handle-release race after `HasExited`.

## `[decided-by-agent]`

- **Packaging scripts under `packaging/windows/` (not `scripts/`):** `scripts/**` is a CODEOWNERS gate path; keeping Windows packaging and installer scripts under `packaging/windows/` keeps all gate paths untouched until the owner decides whether to fold Windows bundling into `cargo xtask bundle` (W6 gate patch).
- **Pure-std `apps/emblem/build.rs` instead of adding `winres`/`embed-resource` to `apps/emblem/Cargo.toml`:** reuses `assets/Emblem.icns` directly and writes a header-free `.rc` compiled by Windows SDK `rc.exe` with zero `Cargo.toml` / `Cargo.lock` churn and zero risk of colliding with `gpui_windows`'s embedded `RT_MANIFEST`.
- **Require exact `Emblem\emblem.exe` parent folder for R9 on Windows:** matches Plan Decision 15 (`%LOCALAPPDATA%\Programs\Emblem\emblem.exe`, `dist\Emblem\emblem.exe`) and prevents accidental real-profile access from the lowercase repo root (`emblem\emblem.exe`) or stray copies in `Downloads\`.
- **Dual installer design (zero-dependency PowerShell setup + Inno Setup 6 `.iss`):** works immediately on any Windows 10/11 PC with zero extra build tools while supporting single-file `Setup.exe` generation as soon as `ISCC.exe` is installed.

## Needs Mac verify

- Commit 1 on `win/w6-setup`: `apps/emblem/build.rs`, `apps/emblem/src/main.rs`, `apps/emblem/src/world_args.rs`.
  - Verify on macOS: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo xtask verify` (confirm `apps/emblem/build.rs` builds cleanly with zero warnings and exits early on non-Windows targets, and all `world_args` tests pass on macOS).

## Still open

- **Owner action (release publishing):** review & merge PR, optionally install Inno Setup 6 (`winget install JRSoftware.InnoSetup`) and re-run `packaging\windows\build-release.ps1` if a single-file `.exe` setup wizard is desired alongside the ZIP, then run the printed `gh release create v0.1.0 ...` command (production releases are human-only).
- **Owner action (GitHub Actions billing):** GitHub Actions jobs on `KJ-AIML/emblem` are paused due to account payment/spending limit; resolve in GitHub Billing so Mac + Windows CI jobs run on PRs again.
- **Remaining W6 scope (Issue #26):** Windows auto-updater (`b8` archive layout, staged folder swap, MOTW removal in Rust, first-run `IShellLinkW` shortcut) and `cargo xtask bundle` Windows gate patch after W1b/W2.
