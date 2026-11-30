# 2026-11-30 — P7 Windows default browser registration & single-instance link handoff

Branch: `win/default-browser` (from `origin/main` `9c74e28`, after PR #49 S0–S4 and PR #50).
Owner report: *"I can't set this to be a default browser, is like window not count this as a browser or smtg Idk."*

## Root cause
1. Neither `packaging/windows/Emblem.iss` nor `packaging/windows/Install-Emblem.ps1` wrote the per-user Windows default-browser registry entries (`HKCU\Software\RegisteredApplications`, `HKCU\Software\Clients\StartMenuInternet\Emblem\Capabilities`, `EmblemURL` / `EmblemHTML` ProgIDs, `OpenWithProgids`, `App Paths`, and `SHChangeNotify`), so Windows Settings → Apps → Default apps did not recognize Emblem as a web browser.
2. Even if Windows launched `"emblem.exe" -- "<url-or-file>"`, `apps/emblem/src/world_args.rs` dropped positional arguments, `apps/emblem/src/links.rs` was gated to macOS only and did not convert local Windows drive paths (`C:\...\page.html`), and `apps/emblem/src/main.rs` dropped arguments on `OpenError::Locked` instead of forwarding them to the running Emblem instance.

## What landed
- **Per-user Windows browser registration (zero admin rights, clean uninstall):**
  - `packaging/windows/Emblem.iss`: added `ChangesAssociations=yes` and `[Registry]` entries under `HKCU`:
    - `Software\RegisteredApplications` (`"Emblem" = "Software\Clients\StartMenuInternet\Emblem\Capabilities"`, `uninsdeletevalue`)
    - `Software\Clients\StartMenuInternet\Emblem` (`DefaultIcon`, `shell\open\command`, `Capabilities\{ApplicationName, ApplicationDescription, ApplicationIcon, Startmenu\StartMenuInternet, URLAssociations\{http,https}->EmblemURL, FileAssociations\{.htm,.html,.xhtml,.xht}->EmblemHTML}`)
    - `Software\Classes\EmblemURL` (`URL Protocol`, `DefaultIcon`, `Application`, `shell\open\command = """{app}\emblem.exe"" -- ""%1"""`)
    - `Software\Classes\EmblemHTML` (`DefaultIcon`, `Application`, `shell\open\command = """{app}\emblem.exe"" -- ""%1"""`)
    - `Software\Classes\{.htm,.html,.xhtml,.xht}\OpenWithProgids` (`"EmblemHTML" = ""`, `uninsdeletevalue`)
    - `Software\Classes\Applications\emblem.exe` (`FriendlyAppName`, `SupportedTypes`, `shell\open\command`)
    - `Software\Microsoft\Windows\CurrentVersion\App Paths\emblem.exe`
  - `packaging/windows/Install-Emblem.ps1` & `Uninstall-Emblem.ps1`: mirrored the identical per-user `HKCU` registration & clean removal (preserving other apps' `OpenWithProgids` values, calling `SHChangeNotify(SHCNE_ASSOCCHANGED)`, with `-SkipBrowserRegistration` opt-out for sandbox tests).
- **Single-instance Windows link handoff (`crates/emblem-sys-win/src/single_instance.rs`):**
  - Added already-locked `"Win32_System_DataExchange"` feature in `crates/emblem-sys-win/Cargo.toml` (zero `Cargo.lock` changes).
  - `LinkReceiver`: creates a per-process `HWND_MESSAGE` window (`EmblemLinkTarget`) on the GPUI main UI thread (zero extra threads), wrapped in `trampoline::guard` (R5).
  - `forward_links(pid, urls)`: targets the exact owning PID from `<profile>/emblem.pid` (preserving R9 world isolation), grants foreground focus via `AllowSetForegroundWindow`, and delivers NUL-separated UTF-8 payloads over `SendMessageTimeoutW(WM_COPYDATA)` (`COPYDATA_MAGIC = 0x454D_424C`, 64 KiB byte cap, 32-link cap, 2 s timeout).
- **Cross-platform CLI & URL intake (shared files — flagged under `Needs Mac verify`):**
  - `apps/emblem/src/world_args.rs`: added `Args::links` and `--` literal separator so Windows shell invocation `"emblem.exe" -- "%1"` can never inject `--world` or `--update-*` flags.
  - `apps/emblem/src/links.rs`: added pure `windows_path_to_file_url` converting local absolute Windows drive paths (`C:\dir\page.html`, `\\?\C:\...`, `D:/...`) to percent-encoded `file:///C:/...` before passing through `SiteUrl::parse` + `on_this_machine` + `is_html_file` (refusing UNC shares, drive-relative paths, control characters, and non-HTML files).
  - `apps/emblem/src/main.rs`: enabled `mod links;` on Windows alongside macOS; forwards `initial_links` to the running world on `OpenError::Locked`; feeds cold-launch `initial_links` and live `LinkReceiver` handoffs into `links::consume` (`tab.new` + `bring_to_front`).

## `[decided-by-agent]` calls
- **Per-user `HKCU` registration only (no `HKLM`, no `UserChoice` hijacking):** matches `PrivilegesRequired=lowest` and Windows 11's user-controlled Default Apps model; installing Emblem makes it appear in Windows Settings → Apps → Default apps with a "Set default" button without taking over the user's current browser.
- **`WM_COPYDATA` on `HWND_MESSAGE` keyed by `<profile>/emblem.pid` instead of a global named mutex/pipe:** guarantees strict R9 world isolation (`--world dev`, `--world smoke`, and the real profile never cross-talk), uses zero extra background threads, and automatically tears down on process exit.
- **`--` literal separator in registered shell command (`"emblem.exe" -- "%1"`):** prevents crafted URLs or filenames starting with `-` from being parsed as Emblem CLI flags.

## Verification & numbers
- Unit tests (`cargo test -p emblem-sys-win -p emblem --locked`):
  - `emblem-sys-win`: 26 passed, 0 failed (including 3 new `single_instance` tests).
  - `emblem`: 820 passed, 0 failed, 2 ignored (including new `world_args` and `links` tests).
- Packaging checks:
  - PowerShell parser (`Parser::ParseFile`): 0 errors on `Install-Emblem.ps1` and `Uninstall-Emblem.ps1`.
  - Inno Setup 6 (`ISCC.exe` 6.7.3): compiled `packaging/windows/Emblem.iss` cleanly (`Emblem-0.1.0-win-x64-setup.exe`, 8,546,173 bytes) into temp dir.
- Live Windows 11 26300 end-to-end smoke test (`target\debug\emblem.exe --world defsmoke`, isolated loopback HTTP server, real profile & real `HKCU` untouched):
  1. Cold launch `-- http://127.0.0.1:<port>/cold` -> opened tab and fetched `/cold`.
  2. Warm handoff `-- http://127.0.0.1:<port>/warm` -> exited `0` (`sent link(s)`), running instance opened tab and fetched `/warm`.
  3. Warm handoff `-- <temp>\local page.html` (space in path) -> exited `0` (`sent link(s)`), running instance converted to `file:///...%20...html` and loaded local HTML (verified via `/from-local-html` ping).
  4. Warm handoff `-- --world C:\Windows\win.ini` -> exited `0`, running instance stayed alive and logged `links: 2 of 2 not opened`.
  5. Clean shutdown via `WM_CLOSE` to visible titled window -> `EmblemLinkTarget` (`HWND_MESSAGE`) did not interfere.
- Full Windows CI gate (`powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1`): **`ci-local: ok`** — `cargo fmt --all --check` ok, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings` ok, `cargo xtask verify` ok (`layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `tests ok`: **2,724 passed, 0 failed, 15 ignored** across 53 suites, `commands-complete ok (128 commands)`, `verify: OK`), `cargo deny check licenses bans` ok (`bans ok, licenses ok`).

## Still open
- Mac verification of the 3 shared files (`apps/emblem/src/{world_args.rs,links.rs,main.rs}`) under `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo xtask verify`.
- Owner interactive check after installing a build containing this PR (e.g. `v0.1.0-win-preview.3`): open **Windows Settings → Apps → Default apps → Emblem**, click **Set default**, and click an `https://` link from another app (e.g. Discord/Slack/Notes) while Emblem is both closed and open.
- Post-preview roadmap continues with remaining W4 (#24: print/PDF/reader/DevTools), W3 Shield (#23), W5 passwords (#25), W1b script pipe (#17), and W6 part 2 updater (#26).
