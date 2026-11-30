# 2026-11-30 — P7 S4 (`win/s4-preview-package`): Windows `preview.2` packaging fixes (Mac review on #42)

## What landed
Addressed all four findings from the Mac-side audit of `v0.1.0-win-preview.1` on issue #42 (and recorded the green Mac-side stack verification at `7b514c7`: `cargo fmt --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo xtask verify` with **3,096 passed, 0 failed**).

Zero Rust or shared-code files were modified; all changes are in `packaging/windows/build-release.ps1` and docs:

1. **No leaked build-machine user/cargo/repo paths in `emblem.exe`:**
   - Added `Get-ReleaseRustFlags` in `packaging/windows/build-release.ps1` to pass `--remap-path-prefix` flags through `CARGO_ENCODED_RUSTFLAGS` (separated by `0x1f`, preserving any pre-existing `CARGO_ENCODED_RUSTFLAGS` or `RUSTFLAGS` tokens, and temporarily clearing `RUSTFLAGS` during the build so Cargo uses the encoded list cleanly).
   - Remaps not only `$env:USERPROFILE=C:\home\user`, but also `$env:HOMEDRIVE$env:HOMEPATH`, any `X:\Users\<account>` root derived from `USERPROFILE`/`CARGO_HOME`/`RUSTUP_HOME`, `$env:CARGO_HOME=C:\home\user\.cargo`, `$env:RUSTUP_HOME=C:\home\user\.rustup`, and `$repoRoot=C:\src\emblem` (ordered broad-to-specific since `rustc` evaluates `--remap-path-prefix` in reverse order). This caught the real-world case where `USERPROFILE` is redirected under a profile manager while `CARGO_HOME` lives under `C:\Users\<account>\scoop\persist\rustup-msvc\.cargo` (the exact source of the 884 `C:\Users\...` hits in `preview.1`).
   - Added `Assert-NoLeakedMachinePaths` post-build verification scanning `emblem.exe` (ASCII and UTF-16LE, both `\` and `/`) and failing immediately if any `[A-Z]:\Users\` or configured machine prefix remains.

2. **POSIX `/` path separators inside the portable ZIP:**
   - Replaced `ZipFile::CreateFromDirectory` (which writes `\` entry names on .NET Framework 4.x / Windows PowerShell 5.1) with `New-PosixZip` using `System.IO.Compression.ZipArchive`, explicitly normalizing all entry names to `Emblem/<rel>` with `/`.
   - Re-opens the created ZIP and verifies entry count, zero backslashes, and `Emblem/` prefix on every entry.

3. **Clean-checkout provenance & commit SHA in release notes:**
   - Added `Get-GitProvenance` which fails if `git status --porcelain` is non-empty (unless `-AllowDirty` is passed explicitly for local testing), captures `HEAD` full & short SHA, embeds the commit SHA in `README.txt` and `RELEASE-NOTES-<tag>.md`, and pins `--target <HEAD>` in the printed owner `gh release create` command.
   - The `v0.1.0-win-preview.2` artifacts are built after this commit from a clean working tree with `target\release\emblem.exe` freshly relinked so binary mtime is strictly after the tagged commit.

4. **UTF-8 without BOM for generated text files:**
   - Replaced PowerShell 5.1 `Set-Content -Encoding UTF8` (which always emits a `EF BB BF` BOM) with `Write-Utf8NoBom` (`System.Text.UTF8Encoding($false)` + LF line endings + post-write byte check) for `README.txt`, `RELEASE-NOTES-<tag>.md`, and `SHA256SUMS.txt`.

## Verification & numbers
- Dirty-tree rejection verified before commit (`build-release.ps1` exited non-zero on modified `packaging/windows/build-release.ps1`).
- Remapped release build verification:
  - `emblem.exe`: `24.88 MiB`, PE GUI subsystem `2`, `ProductVersion=0.1.0`, embedded `32x32` icon, **0** `C:\Users\` / machine-path hits (down from **884** in `preview.1`).
  - `Emblem-0.1.0-win-x64.zip`: `9.48 MiB <= 20 MiB`, **8** entries, all `/` separators (**0** backslashes).
  - `Emblem-0.1.0-win-x64-setup.exe`: `8.15 MiB` (Inno Setup `6.7.3`).
  - `README.txt`, `RELEASE-NOTES-v0.1.0-win-preview.2.md`, `SHA256SUMS.txt`: UTF-8 without BOM (`first 3 bytes != EF BB BF`).
- `scripts\ci-local.ps1`: `ci-local: ok` (2,713 passed, 0 failed, 15 ignored; zero gate files modified).
- Mac-side verification of the full branch stack (`7b514c7`, issue #42): `cargo fmt --all --check` ok, `cargo clippy --workspace --all-targets -- -D warnings` ok, `cargo xtask verify` ok (**3,096 passed, 0 failed**).

## `[decided-by-agent]`
- Remapped `CARGO_HOME`, `RUSTUP_HOME`, `HOMEDRIVE+HOMEPATH`, extracted `X:\Users\<account>` root, and `$repoRoot` in addition to `$env:USERPROFILE`, because profile-redirected Windows environments (such as AgSwitch) set `USERPROFILE` deeper than the `C:\Users\<account>` path where `CARGO_HOME` lives; remapping only `$env:USERPROFILE` would have left all 884 `.cargo\registry` paths intact.
- Added `-AllowDirty` (default off) so local developers can test packaging edits without committing, while default release runs strictly enforce clean-tree provenance.

## Still open
- Owner publishes `v0.1.0-win-preview.2` (`--prerelease`, `--target <commit>`) and merges the open PR chain (#43 -> #44 -> #45 -> S3 -> S4) onto `main`.
- Post-preview Windows milestones: W1b (#17), W3 (#23), W4 remainder (#24), W5 (#25), W6 auto-updater + Authenticode signing (#26 part 2), and upstream `gpui_windows` VSync idle CPU follow-up.
