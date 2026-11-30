# 2026-11-30 — P7 S4: Final Windows 0.1.0 Preview Package (`v0.1.0-win-preview.1`)

Branch: `win/s4-preview-package` (combines S0 + S1 `win/w6-setup` + S2 W2-A/B/C + S3 `win/s3-find-zoom` cleanly on top of `origin/main` `69c06a4`).
Shared files touched beyond S0 + S1 + W2-B: **none**.

## What landed

1. **Combined S0 + S1 + S2 + S3 preview branch (`win/s4-preview-package`):**
   - Merged `win/w6-setup` (`f3a5fe5`) cleanly onto `win/s3-find-zoom` (`27b1523`) with only a docs table conflict in `docs/emblem/windows-status.md`.
2. **Accurate Windows 0.1.0 preview release notes (`packaging/windows/build-release.ps1`):**
   - Added "What's included in this Windows preview" (core browsing/UI, R1 lifecycle/pressure, R5 crash recovery & `LoadFailed`, pop-ups/dialogs/Basic Auth/TLS certs/external schemes, R4/R9 profiles & disk-clean Private tabs, native WebView2 Find on page & Page Zoom) and real measured Windows 11 baseline numbers to the generated `RELEASE-NOTES-v0.1.0-win-preview.1.md`, alongside the explicit list of post-preview items not yet shipped.
3. **Final Windows x64 preview artifacts built in `dist/` (gitignored, ready for owner to publish as `--prerelease`):**
   - `dist/Emblem/emblem.exe`: **24.76 MiB**, PE GUI subsystem (`2`, zero console window), `ProductVersion=0.1.0`, embedded 32/64/128/256 px Peel `.ico` (`Icon=32x32`), `bench-seed` verified absent from `cargo tree --locked -e features -p emblem`.
   - `dist/Emblem-0.1.0-win-x64.zip`: **9.44 MiB** (`<= 20 MiB` budget OK)
     - SHA-256: `1c335016e9b705bef6411d452a103f96c3bd4ac61a431757c75b69268b43b3b0`
   - `dist/Emblem-0.1.0-win-x64-setup.exe`: **8.12 MiB** (Inno Setup 6.7.3 per-user installer)
     - SHA-256: `66553644b3626c59af4c0ba90074bfaf20bbdcdae88234454e0d60f7928eb567`
   - `dist/SHA256SUMS.txt` and `dist/RELEASE-NOTES-v0.1.0-win-preview.1.md`

## Numbers & verification

- `powershell -NoProfile -ExecutionPolicy Bypass -File scripts\ci-local.ps1`:
  **`ci-local: ok`**
  - `cargo fmt --all --check`: ok
  - `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`: ok
  - `cargo xtask verify`: `layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`
  - Workspace tests: **2,707 passed, 0 failed, 15 ignored** (53 suites)
  - `cargo deny check licenses bans`: `bans ok, licenses ok`
- Live WebView2 integration suite (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`):
  **13 passed, 0 failed, 113 checks passed, 0 checks failed** (verified on `win/s3-find-zoom` `27b1523`; zero changes to `crates/emblem-web-wv2` in S4).
- Packaged release binary live smoke test (`dist\Emblem\emblem.exe --world s4smoke3`):
  - Visible GPUI window (`class='Zed::Window'`, `title='Emblem'`, zero console window), zero WebView2 helper processes on the native Welcome page (R1), clean `WM_CLOSE` exit (`EXITED=True`, `EXITCODE=0`), isolated world folder `%LOCALAPPDATA%\Emblem (s4smoke3)` created and cleaned up without touching `%LOCALAPPDATA%\Emblem` (R9).

## Decisions `[decided-by-agent]`

- `[decided-by-agent]` Combined S1 (`win/w6-setup`) onto `win/s3-find-zoom` in a dedicated `win/s4-preview-package` branch rather than altering the already-clean standalone S0/S1/W2/S3 branches, so the owner and Mac controller can review/merge either incrementally (PR by PR) or via the combined preview branch.
- `[decided-by-agent]` Did **not** publish the GitHub release (`v0.1.0-win-preview.1`) or merge to `main`: production releases, tags, and merges to `main` remain human-only actions (`AGENTS.md`).

## Still open

- **Owner / Mac controller:**
  1. Verify shared files on macOS (`apps/emblem/build.rs`, `apps/emblem/src/{app.rs,main.rs,profile_tests.rs,wiring.rs,world_args.rs}`).
  2. Merge the preview PR stack (`win/s0-sync-main`, `win/w6-setup`, `win/w2a-lifecycle-crash-loadfailed`, `win/w2b-popups-dialogs`, `win/w2c-live-tests-and-numbers`, `win/s3-find-zoom`, `win/s4-preview-package`) into `main`.
  3. Publish the Windows preview pre-release on GitHub with `--prerelease` using the exact `gh release create v0.1.0-win-preview.1 ...` command printed by `packaging/windows/build-release.ps1` (keeps macOS `v0.1.0` / `releases/latest` untouched).
- **Post-preview (after `v0.1.0-win-preview.1`):**
  - W3 Shield (#23), W4 remaining page tools (#24: downloads, print, PDF, reader, DevTools), W5 passwords/vault (#25), W1b script pipe (#17), W6 part 2 auto-updater (#26), and upstream `gpui_windows` VSync idle-CPU fix.
