# 2026-12-14 — Windows automatic updates: Task 0 shared seams (#26, G-04)

Branch: `feat/windows-updater` (from `main` `e82f7e1`, 0.1.4).
Plan: `docs/plans/2026-12-14-emblem-windows-updater-plan.md`.

## What landed
- **`crates/emblem-blueprint/src/updates.rs` & `lib.rs`:** added `FEED_URL_WINDOWS` (`…/releases/latest/download/appcast-win.json`) and `feed_url()` picking by `cfg!(windows)` (keeping Mac `FEED_URL` untouched). Added unit tests covering `FEED_URL_WINDOWS` and `feed_url()`.
- **`crates/emblem-domain/src/update/{archive,mod}.rs`:** added `APP_DIR_WINDOWS` (`"Emblem"`), `NameRules { Mac, Windows }`, `ArchiveRefusal::WindowsName`, and parameterized `entry_path(name, root, rules)`. Under `NameRules::Windows`, refuses NTFS reserved device names (`CON`, `PRN`, `AUX`, `NUL`, `COM1`..`COM9`, `LPT1`..`LPT9`, `CONIN$`, `CONOUT$`), `:` (alternate data streams), and trailing `.` or space; Mac rules accept them unchanged.
- **`crates/emblem-sys-mac/src/unpack.rs`:** updated call site to pass `(APP_DIR, NameRules::Mac)`. No Mac behaviour change.
- **`apps/emblem/src/{main,updater}.rs`:**
  - Switched `apply_at_launch` and `updater::plan` to `emblem_blueprint::feed_url()`.
  - Added `updater::compiled_bundle_facts()` (`env!("CARGO_PKG_VERSION")` + `build_of`) and wired the Windows `#[cfg(windows)]` arm in `main.rs` (when `is_installed_app(exe)`) and `updater::launch_update`.
  - Extended `the_blueprints_constants_are_both_empty_or_both_usable` to check both `FEED_URL` and `FEED_URL_WINDOWS`, and added `windows_install_path_with_compiled_version_enables_updates_and_target_path_does_not`.
- **Parity & docs:**
  - Updated `docs/emblem/parity-sites.txt` (`crates/emblem-blueprint/src/updates.rs`: 2, `apps/emblem/src/main.rs`: 49, `apps/emblem/src/updater.rs`: 3 — all under `G-04`).
  - Updated `G-04` in `docs/emblem/parity-mac-windows.md` and added the Windows section to `docs/emblem/updates.md`.
- **Release tooling:** added executable `scripts/publish-win.sh` (downloads `Emblem-<version>-win-x64.zip` + `SHA256SUMS-win.txt`, verifies SHA-256, writes `appcast-win.json` with `min_os: "10.0.19045"`, signs both with `minisign -S` without `-l`, verifies against `UPDATE_KEY`, uploads `.zip.minisig` then `appcast-win.json` + `.minisig`).

## Decisions `[decided-by-agent]`
- Added `ArchiveRefusal::WindowsName` rather than overloading `Unsupported` so Windows NTFS name refusals are explicit and self-describing in tests and logs.
- Also added the `cfg!(windows)` branch in `updater::launch_update` (next to `main.rs`) so Stream W's `apply_at_launch` gets the compiled Windows version/build without needing an `Info.plist`.

## Gates
- `cargo fmt --all`: clean
- `cargo clippy --workspace --all-targets -- -D warnings`: clean (0 warnings)
- `cargo xtask verify`: `layers`, `never-abort`, `parity` (262 OS branches in 33 files, 40 registry entries), `purity`, `unsafe`, `tests` (including `update_flow_tests`, unchanged), `commands-complete` (129 commands) — all OK
- `bash -n scripts/publish-win.sh`: OK

## Review fixes (2026-12-14)
- **Blocker (`OsVersion::parse`):** raised per-part digit cap from 4 to 6 in `crates/emblem-domain/src/update/feed.rs` so 5-digit Windows build numbers (`10.0.19045`, `10.0.26100`) parse cleanly; updated length-guard test to `"1234567"` and added `windows_feed_min_os_compares_five_digit_builds` (`10.0.26100` → `Offer`, `10.0.17763` → `NeedsNewerMacOs`).
- **Windows wording (`os_copy`, D-20):** added `os_copy::update_needs_os_line(min_os, pc)` (`"A newer version needs Windows build {patch} or later."` on Windows, `"A newer version needs macOS {min_os}."` on macOS), wired Settings to it, and verified via `os_copy` tests that no Mac words appear on Windows.
- **NTFS reserved names:** added superscript digits `¹`, `²`, `³` (`COM¹`..`COM³`, `LPT¹`..`LPT³`) to `is_windows_forbidden_component`.

## Still open
- **Merge order:** keep Task 0 on `feat/windows-updater`; land Task 0 and Stream W together in **one PR** to `main` (so Windows never ships with updates enabled against stubbed `Staging::create`).
- **Stream W (on the Windows PC):** implement `crates/emblem-sys-win/src/{staged,unpack,relaunch}.rs` (note: refuse case-insensitive duplicate archive entries in `unpack.rs`, e.g. `Emblem/a.dll` vs `Emblem/A.DLL`), `--finish-update` entry in `apps/emblem/src/main.rs` + `world_args.rs`, unit tests for the swap state machine / `can_replace` / `--finish-update`, and the Windows 11 loopback live update test (`1005 → 1006` + held-file rollback).
