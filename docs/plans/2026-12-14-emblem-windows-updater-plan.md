# Emblem: automatic updates on Windows (#26, G-04): implementation plan

> **For agentic workers:** read `AGENTS.md`, `docs/emblem/parity-mac-windows.md`, `docs/emblem/updates.md` and this plan first. The Mac updater is the reference: same rules, same key, same checks.

**Goal:** a Windows install of Emblem checks a signed feed, downloads the new zip, checks it, and swaps it in at the next launch, as the Mac does. Check for Updates…, the daily check, "Version X is ready" and Install work on Windows. With this, G-04 and the rows "Automatic updates" and "Update notice from the daily check" in the parity table become ✅ on Windows.

**Why now:** on Windows, Check for Updates says "Updates are not set up in this build." (owner report, 2026-12-12). It is not a bug: `updater::plan` turns updates on only when it can read the version and build from a macOS `Info.plist`, and Windows has none.

**Base:** `main` = `e82f7e1` (0.1.4). Branch `feat/windows-updater`.

## What exists (read from the code, 2026-12-14)

- **Shared and ready:**
  - feed check and signature (`emblem-domain` `update/feed.rs`: `check`, `build_of`, `OsVersion`);
  - the state, the notices, the commands (`update/state.rs`, `emblem-engine` `cmds/update.rs`);
  - the network jobs, with the GitHub redirect hosts (`apps/emblem/src/updater.rs` `Runtime`, `fetch_feed`, `stage`);
  - the debug-build test-world seam (`--update-feed`, `--update-key`, `--update-build`, loopback http);
  - the test signer (`update/testsign.rs`).
- **The seam for Windows exists:** `apps/emblem/src/platform.rs` aliases `sys` to `emblem_sys_win`, which already has `relaunch.rs` and `staged.rs` with the Mac API as stubs (`Staging::create` → `Err(StageError::Disk)`, `bundle_path` → `None`, `apply_staged` → nothing, `relaunch` → `Err`).
- **Also already there:**
  - `world_args::is_installed_app` already recognises `…\Emblem\emblem.exe` outside `target\`;
  - `emblem-sys-win` `os::os_version()` works (`RtlGetVersion`);
  - `packaging/windows/Install-Emblem.ps1` installs to `%LOCALAPPDATA%\Programs\Emblem` and clears Mark-of-the-Web.
- **Mac-only today (the gaps):**
  1. `main.rs` gets the running version from `updater::bundle_facts(Info.plist)`: `None` on Windows, so `plan` returns `config: None` ("not set up").
  2. `emblem_blueprint::FEED_URL` is one address, `…/releases/latest/download/appcast.json`, which is the Mac feed (Mac zip, `min_os` 14.0).
  3. `update/archive.rs` `entry_path` requires every entry under `Emblem.app/`; the Windows zip's root is `Emblem/`.
  4. Unpack and swap are `emblem-sys-mac` (`unpack.rs`, `staged.rs`, `relaunch.rs`).
- **Parity:** `parity-sites.txt` has `apps/emblem/src/updater.rs 2 G-04 D-19`.

## Decisions `[decided-by-agent]`

1. **A separate Windows feed:** `appcast-win.json` and `appcast-win.json.minisig`, on the **same** GitHub release as the Mac files, with the same JSON fields and the same minisign key.
   - `url` is `…/download/vX/Emblem-X-win-x64.zip`, and `min_os` is `10.0.19045` (Windows 10 22H2).
   - The Mac feed is not touched. The old plan's idea was one feed with per-platform entries. It is dropped: every installed Mac copy reads `appcast.json` strictly, and changing its shape is a risk for no gain.
2. **The feed address per OS is data, not a `cfg` in shared logic.**
   - `emblem_blueprint::updates` gains `FEED_URL_WINDOWS` (`…/releases/latest/download/appcast-win.json`) and a `fn feed_url() -> &'static str` that picks by `cfg!(windows)`.
   - That one site goes in the parity registry as a G-04 line. The `UPDATE_ASSET_HOSTS` and `UPDATE_KEY` constants are shared.
3. **The running version on Windows is the build's own:** `env!("CARGO_PKG_VERSION")` of `apps/emblem` (the workspace version), so 0.1.5 → build 1005 by `build_of`.
   - `main.rs`: on Windows, `bundle` = `Some((version, build_of(version)))` when `is_installed_app(exe)`, else `None`.
   - This is one new `cfg(windows)` arm next to the existing ones in `main.rs`, registered. Debug builds and copies under `target\` stay off (R9), exactly as on the Mac.
4. **The archive root is per platform:** `update/archive.rs` gets a `root: &str` parameter: `"Emblem.app"` on the Mac and `"Emblem"` on Windows (a constant per platform crate, passed in).
   - Every other rule stays as it is: relative names, no `..`, no links, size and ratio limits.
   - On Windows the zip has no Unix modes. `entry_mode(None, …)` already gives `0644`/`0755`, and the mode is ignored on NTFS.
   - **Also refused on Windows:** names that are reserved device names (`CON`, `NUL`, `COM1`…), names with `:` (an alternate data stream), and names with a trailing dot or space.
5. **Stage (`emblem-sys-win` `staged.rs`):**
   - Download into `%LOCALAPPDATA%\Emblem\Updates\<build>\` (the profile's `Updates` folder, as on the Mac) and check its SHA-256 against the feed. The zip's signature is checked first, by the shared code.
   - Unpack with the archive rules into `Updates\<build>\Emblem\` and write a `ready` marker last.
   - Never write a `Zone.Identifier` stream, and delete one if the zip had it. Without this, SmartScreen would warn on every update.
   - Only one staged build is kept; the newest wins.
6. **The swap (`emblem-sys-win` `relaunch.rs`) uses the new exe as its own helper, so there is no second binary.** Windows will not move or overwrite a running `emblem.exe`, so the swap cannot happen inside the old process the way the Mac does it. At the next launch (`apply_at_launch`, before any window, holding the profile lock as on the Mac):
   1. Copy `Updates\<build>\Emblem\emblem.exe` to `%TEMP%\emblem-update-<build>.exe` and start it with `--finish-update --old-pid <pid> --install <dir> --staged <dir> -- <original args>`. Then the old process exits.
   2. The helper waits for that pid to exit (`WaitForSingleObject`, 30 s, then gives up and leaves everything as it was).
   3. It renames `<install>` to `<install>.old-<build>`, then moves `<staged>` to `<install>`. Both are `MoveFileExW` on the same volume.
      - **If the second move fails, it renames `.old` back and starts the old app.** The person always ends up with a working Emblem.
   4. It starts `<install>\emblem.exe <original args>` and exits.
   5. The next launch deletes `<install>.old-*` and `%TEMP%\emblem-update-*.exe` (`sweep_leftovers_beside`).
   - `--finish-update` is accepted only by a release build whose own path is in `%TEMP%` and named `emblem-update-<build>.exe`. Any other copy refuses it (R9), and it never opens a window or a profile.
   - **Fallback if a rename fails** because something holds a file in the old folder (an antivirus scan, an Explorer window): retry 3 times, 1 s apart; then roll back and log it. Settings says "The update could not be installed. It will be tried again at the next launch." The staged build is kept.
7. **Where an update can never apply (`can_replace`):**
   - The install folder's parent must be writable by this user, and the install must not be under `%ProgramFiles%` or `%ProgramFiles(x86)%` (only a copy someone put there by hand: both `Install-Emblem.ps1` and `Emblem.iss` install per user, `{localappdata}\Programs\Emblem`, `PrivilegesRequired=lowest`). Otherwise updates are checked and offered, but not downloaded, exactly as the Mac's "not this user's to move".
   - A portable copy unzipped anywhere (`…\Emblem\emblem.exe`) updates in place.
8. **Single instance:** `single_instance.rs` already hands a second launch to the running Emblem. The swap runs only in the first instance, before that check. The helper's launch of the new exe is an ordinary first launch.
9. **Release tooling (Mac side, the owner signs):**
   - `publish.sh` stays for the Mac files. A new `publish-win.sh` runs after the Windows agent has uploaded `Emblem-X-win-x64.zip` and `SHA256SUMS-win.txt`. It:
     1. downloads both and checks the sum;
     2. writes `appcast-win.json`;
     3. signs the zip and the feed with the same key (`minisign -S`, never `-l`) and checks both against `UPDATE_KEY`;
     4. uploads `Emblem-X-win-x64.zip.minisig`, `appcast-win.json` and `appcast-win.json.minisig` to the same release.
   - Until `publish-win.sh` has run, `releases/latest/download/appcast-win.json` is the previous release's feed, or a 404 the first time. Windows copies then see "no update" or a quiet failure of the daily check. Nothing breaks.
   - `build-release.ps1` (Windows agent): the zip root stays `Emblem/` with `/` separators. No change is expected; check that it has no Unix symlink entries.
10. **What the person sees:**
    - The same words as on the Mac ("Version X is ready. Open Settings to install it.", Install, "Emblem will update the next time it opens").
    - `os_copy` (D-20) for any line that names the OS.
    - No new UI.
11. **First update:** Windows copies of 0.1.4 and earlier have no updater, so the first version with one (0.1.5 or later) is installed by hand once; after that it updates itself. The release notes say so.
12. **Not done:**
    - A code-signing certificate. SmartScreen still warns on the **first** install (owner item); updates do not trigger it, because Mark-of-the-Web is cleared.
    - ARM64 Windows.
    - Delta updates.
    - Updating a copy someone put in `%ProgramFiles%` by hand.

## Work (two streams, disjoint files)

### Task 0: shared seams (Mac controller, branch `feat/windows-updater`, about 2 h)
- **Files:**
  - `emblem-blueprint` `updates.rs`: `FEED_URL_WINDOWS` and `feed_url()` (decision 2).
  - `emblem-domain` `update/archive.rs`: the root as a parameter, plus the Windows name rules (decision 4).
  - `emblem-sys-mac` `unpack.rs`: passes `"Emblem.app"`. No behaviour change.
  - `apps/emblem/src/main.rs`: Windows `bundle` from the build's version (decision 3).
  - `parity-sites.txt` and the registry (G-04 lines).
  - `scripts/publish-win.sh` template, with the same checks as `publish.sh` (decision 9).
  - `docs/emblem/updates.md`: a Windows section.
- **Tests:**
  - `feed_url()` per OS.
  - archive: the root parameter; `CON`, `nul.txt`, `a:b`, `x.` and `x ` refused under the Windows rules and accepted under the Mac rules; every existing Mac rule unchanged.
  - `plan` with a Windows-style install path and the build's version gives a config, and a `target\` path gives none.
  - The Mac updater tests (`update_flow_tests`, 1,749 lines) stay green, unchanged.
- **Gates:** fmt, clippy `-D warnings`, `cargo xtask verify` (parity ok), and the workspace tests.

### Stream W: the Windows half (Windows agent, branch `win/updater` from Task 0, about 1–2 days)
- **Owns:** `crates/emblem-sys-win/src/{staged,relaunch}.rs`, a new `crates/emblem-sys-win/src/unpack.rs`, the Windows-only `--finish-update` entry in `apps/emblem/src/main.rs` (one `cfg(windows)` arm, registered), `world_args.rs` (accept `--finish-update` only as decision 6 says), `packaging/windows/*` if needed.
- **Does not touch:** `emblem-sys-mac`, `emblem-domain` (ask the controller), the Mac's `publish.sh`.
- **Tests:**
  - unit: the swap as a state machine with fake ops (happy path; second move fails → roll back; old pid never exits → nothing moved; a held file → retries then roll back); `can_replace` for `%ProgramFiles%`, a read-only parent and a portable folder; `--finish-update` refused from any path other than `%TEMP%\emblem-update-<build>.exe`.
  - **live, Windows 11, test world (the debug seam):**
    1. Build two debug builds labelled 1005 and 1006.
    2. Serve 1006's zip and an `appcast-win.json` signed with `testsign` on loopback.
    3. Run 1005 with `--update-feed/--update-key/--update-build`: Check for Updates offers 1006, downloads and stages it.
    4. Quit and reopen: 1006 runs from the same folder, `.old-*` and the temp helper are gone after one more launch, the profile is intact.
    5. Repeat with a file held open in the install folder: it rolls back, the old version still opens, and the next launch tries again.
  - The SmartScreen check: no "Windows protected your PC" on the updated exe (no `Zone.Identifier`).

### Verification before the first real release with it
- Mac: every gate green, and `update_flow_tests` unchanged. The Mac 0.1.(n) → 0.1.(n+1) update is not affected (the feed and zip names are unchanged).
- Windows: the live steps above, plus a real update over GitHub the first time it ships:
  1. Install release N by hand.
  2. Publish N+1 (Mac files, Windows files, `publish-win.sh`).
  3. On the Windows PC, Check for Updates → Install → reopen → About says N+1.

  This only works once N itself has the updater, so the first real proof is the second Windows release after this lands. Until then, the loopback test world is the proof.

## Risks
1. **The swap:** a rename blocked by antivirus or an open Explorer window. Mitigation: retries, rollback, and keeping the staged build. Never leave the person without a working `emblem.exe`.
2. **Hostile archive on NTFS:** device names, ADS `:` names, trailing dots and spaces, and long paths (over 260 characters). Mitigation: the archive rules (decision 4) and `\\?\` paths in unpack.
3. **`--finish-update` as an attack surface:** accepted only from the exact temp name, by a release build, and it opens no profile.
4. **The Windows feed published before the zip:** `publish-win.sh` uploads the feed last, after checking that the zip is on the release.
5. **Mac regression:** the only shared changes are the archive root parameter and `feed_url()`. The Mac's tests and a Mac update from 0.1.(n) are the check.

## Owner items
- Each release: run `publish-win.sh` after the Windows zip is up. It uses the same key and asks for the password twice.
- Optional later: a Windows code-signing certificate, so the first install doesn't show the SmartScreen warning.
