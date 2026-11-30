# 2026-11-30: P7 S1 — Rebase PR #36 on `main` (`69c06a4`) and switch preview tag to `v0.1.0-win-preview.1`

Branch `win/w6-setup` (PR #36) rebased onto `win/s0-sync-main` (PR #43, `origin/main` `69c06a4`). Tracking issue: #42 (step **S1**).

Machine: Windows 11 Home 26300, `x86_64` (`AMD64`), WebView2 runtime `158.0.4370.45`, Windows SDK `10.0.26100.0`, Visual Studio 2022 Community MSVC `14.44.35207`, `rustc 1.99.0`, Inno Setup `6.7.3`.

## What landed

- Rebased PR #36's shared commit (`apps/emblem/build.rs`, `apps/emblem/src/main.rs`, `apps/emblem/src/world_args.rs`) cleanly onto S0 (`origin/main` `69c06a4` + `48f21f9`) with zero code conflicts.
- Updated `packaging/windows/build-release.ps1` and `docs/emblem/windows-release.md` per #42 ("Release"):
  - Added `-ReleaseTag` parameter defaulting to `v<version>-win-preview.1` (`v0.1.0-win-preview.1`), always passing `--prerelease` in the printed owner-only `gh release create` command so macOS `v0.1.0` and `releases/latest` (the macOS update feed) are never touched.
  - Updated generated `RELEASE-NOTES-<tag>.md` to explicitly list what is not yet included in the Windows preview (Shield, passwords, page tools beyond find & zoom, split view, extensions, auto-updater, code signing).
  - Hardened `Find-Iscc` to also check `%USERPROFILE%\AppData\Local\Programs\Inno Setup 6\ISCC.exe` and Windows Uninstall registry `InstallLocation` so Inno Setup 6 is found even when `$env:LOCALAPPDATA` is redirected.
- Verified fresh release packaging with the updated Peel `assets/Emblem.icns` from `main` (#38) and Inno Setup `6.7.3`.
- **Zero gate files edited.**

## Numbers

- **`scripts/ci-local.ps1` (`ci-local: ok`):**
  - `cargo fmt --all --check`: ok
  - `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`: ok (`12.95s`)
  - `cargo xtask verify`: `layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `tests ok` (**2,675 passed; 0 failed; 2 ignored** — `emblem` 808 passed), `commands-complete ok` (128 commands)
  - `cargo deny check licenses bans`: `bans ok, licenses ok`
- **Release packaging (`packaging\windows\build-release.ps1`):**
  - `target\release\emblem.exe`: **24.51 MiB**, PE subsystem = `2` (`IMAGE_SUBSYSTEM_WINDOWS_GUI`), `ProductVersion = 0.1.0`, embedded Peel icon `32x32` (32/64/128/256 px PNG entries).
  - `dist\Emblem-0.1.0-win-x64.zip`: **9.35 MiB** (`<= 20 MiB` budget).
  - `dist\Emblem-0.1.0-win-x64-setup.exe`: **8.07 MiB** (Inno Setup 6.7.3, 6.1 s).

## `[decided-by-agent]`

- **Rebased `win/w6-setup` onto `win/s0-sync-main` (PR #43):** keeps `scripts/ci-local.ps1` 100% green on PR #36 today while keeping S0 isolated in PR #43 for fast independent merge; once PR #43 merges, PR #36 contains only its own S1 commits.
- **Registry fallback in `Find-Iscc`:** guarantees `build-release.ps1` locates `ISCC.exe` across both standard and redirected `LOCALAPPDATA` environments.

## Needs Mac verify

- S0 commit (`48f21f9`): `apps/emblem/src/wiring.rs`, `apps/emblem/src/profile_tests.rs`.
- S1 shared commit (`b30e000`): `apps/emblem/build.rs`, `apps/emblem/src/main.rs`, `apps/emblem/src/world_args.rs`.
  - Verify on macOS: `cargo fmt --all --check`, `cargo clippy --workspace --all-targets --locked -- -D warnings`, `cargo xtask verify`.

## Still open

- Merge S0 PR #43 and S1 PR #36 after Mac verify.
- **S2:** W2 (#22) — tabs, sleep, session restore, crashes (one Reload), pop-ups, dialogs, profiles, private tabs, `WebEvent::LoadFailed`, and first Windows performance numbers in a devlog.
- **S3:** Minimum page tools from #24 — find and page zoom.
- **S4:** Final preview package built after S2 + S3 for owner to publish under `v0.1.0-win-preview.1` (`--prerelease`).
