# Emblem on Windows: status

Updated: 2026-11-27 by the Mac controller (the Windows agent updates this file from its first commit on).
Machine: <not yet known: Windows 11 build, x86_64 or ARM64, WebView2 runtime version, rustc 1.99.0>.
Based on main: `9d55f74` (2026-11-27).

## Steps
| Step | Issue | Branch | State | Last commit | Notes |
|---|---|---|---|---|---|
| W0-S cfg-gating | #19 | win/w0-cfg | not started | | first task; handoff section 6 |
| W0-G gate patch | #20 | (Mac side) | waiting for the owner's OK | | the patch is written on the Mac after the owner says yes |
| W1 window + one page | #21 | win/w1-window | not started | | after W0-S |
| W1b script pipe | #17 | win/w1b-pipe | not started | | after W1 |
| W2 tabs, sleep, session, private | #22 | win/w2-tabs | not started | | after W1 |
| W3 Shield, user scripts | #23 | | not started | | after W2 |
| W4 page tools | #24 | | not started | | after W2 |
| W5 passwords | #25 | | not started | | after W2; P4 is already in `main` |
| W6 packaging, updater | #26 | | not started | | after W2 |

## Needs Mac verify (shared code)
- (none yet)

## Proposed gate changes (for the Mac controller, after the owner's OK)
- (none yet; W0-S step 8 writes the W0-G proposal here)

## Owner items
- W0-G (#20): the owner must say "ok gate" before the xtask/CI patch is made. Until then `cargo xtask verify` does not compile on Windows.
- ADR-007 (Windows platform crates and the script pipe): written in W0-S, status Proposed; the owner accepts it.
- New dependencies (`webview2-com`, direct `windows` use) are owner items when W1 adds them.

## API the app now needs from emblem-sys-win / emblem-web-wv2   (the Mac controller adds rows when a Mac phase adds a call)
- (none yet; the plan's Part 2 lists the first set. Since P4, the app also calls the vault seams: keychain, auth, pasteboard, trash. They belong to W5.)

## Incoming changes   (the Mac controller writes here)
- 2026-11-27, `main` = `9d55f74`:
  - P4 passwords is in `main` (merge `864bc60`): 64 `Effect` variants (was 50), 32 `WebEvent` variants, 128 commands, the vault ports `VaultStore`, `Authenticator`, `SecretBoard` in `crates/emblem-engine/src/ports.rs`, `Capabilities::{sign_in_forms, passkeys}`. New Mac-only files in `emblem-sys-mac` (`keychain`, `keychain_file`, `auth`, `pasteboard`, `trash`, `search_import`) and `emblem-web-wk` (`forms.rs`, `forms.js`, `passkeys_off.js`); they are Mac-only, you never build them.
  - The updater follows GitHub Releases' redirect to its CDN (ADR-008, Proposed; `emblem-net` and `emblem-blueprint/src/updates.rs`). Updates stay off until the owner makes a signing key. Windows' feed entry and swap are W6.
  - `CONTRIBUTING-WINDOWS.md`, `CONTRIBUTING.md`, `ROADMAP.md`, `docs/CODEMAP.md` added.
  - The Unix-only items in the shared crates were re-checked against this commit: the line numbers in the first handoff were from before P4. The handoff's section 6 now names the tests; nothing new needs gating in L0 to L4. (`apps/emblem` uses Unix sockets and `PermissionsExt` in `script.rs`, `updater.rs`, `update_flow_tests.rs` and `app.rs` tests, all behind the `cfg(target_os = "macos")` on its `mod` lines in W0-S step 6.)
- Paused (not in `main`, not coming soon): split view and several windows (P5b), extensions (P6x).
