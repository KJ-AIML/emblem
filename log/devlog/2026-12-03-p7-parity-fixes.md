# 2026-12-03: Windows parity fixes B-01 through B-07 (`win/parity-fixes-b1-b7`)

After syncing `origin/main` (`51f006b`, PR #62 parity rules + `parity` gate and PR #66 Bookmarks `CAN_PICK_FILE`), closed all seven initial Windows parity defects (`B-01` through `B-07`) and capability-gating items (`G-13`) from `docs/emblem/parity-mac-windows.md` / issue #65 while verifying the new `parity` gate on real Windows 11.

## What landed
- **`B-01` (OS-native wording, shortcut labels, and Welcome preview chrome; new registry entry `D-20`):**
  - Added single-source `apps/emblem/src/ui/os_copy.rs` (one `cfg!(windows)` branch `IS_WINDOWS`) with `OsCopy::MAC` (reusing the original Mac constants directly so Mac strings stay byte-for-byte identical) and `OsCopy::WINDOWS` (`Ctrl+S`, `Ctrl+Shift+R/U/H`, `Show in Explorer`, `Emblem menu`, `this PC`, `your PC`, `Windows Credential Manager`, `Windows`).
  - Wired `os_copy` into `ui/notice.rs`, `ui/foot.rs`, `ui/window.rs`, `ui/space_forms.rs`, `ui/pages/{downloads,hidden,passwords,settings,welcome}.rs`, with unit tests verifying every Windows string and every Settings field help/warning contains zero Mac glyphs (`⌘`, `⌥`, `⌃`, `⇧`) or macOS terms (`Finder`, `macOS`, `this Mac`, `your Mac`, `keychain`, `WebKit`, `View >`).
  - Added `PreviewChrome::{Mac, Windows}` in `ui/pages/welcome.rs` so the Screen 2 live preview draws Mac traffic lights on macOS and Windows Peel + `— □ ×` caption chrome on Windows.
- **`B-02` (`ReloadFromOrigin` on Windows):**
  - Wired `Effect::ReloadFromOrigin` in `crates/emblem-web-wv2/src/{lib,view}.rs` to CDP `Page.reload({"ignoreCache":true})` (canceling held dialogs first, guarded fallback to `Reload()`) so `Ctrl+F5` and `Ctrl+Alt+R` perform a real cache-bypassing reload.
  - Added live WebView2 test `reload_from_origin_and_long_title_clip` in `crates/emblem-web-wv2/tests/wv2.rs` proving `/cached-hit` (`Cache-Control: public, max-age=3600`) triggers a fresh server hit on `ReloadFromOrigin`.
- **`B-03` & `G-13` (capability gating in engine and Settings):**
  - Added `BrowserState::{reader_missing, content_rules_missing}` (`crates/emblem-domain/src/{state,profiles}.rs`), populated from `!caps.isolated_world` and `!caps.content_rules` in `apps/emblem/src/{wiring,main}.rs`, plus `platform::HAS_SCRIPT_SOCKET`.
  - Gated `reader.toggle` and `reader.toggleForTest` (`crates/emblem-engine/src/cmds/reader.rs`, `NO_READER_MESSAGE`, `crates/emblem-engine/tests/reader.rs`) on `reader_missing` so pressing `Ctrl+Shift+R` on Windows returns `Unavailable` up front without emitting `Effect::Eval`, and shows `"Reading mode is not available on Windows yet."` in the notice bar.
  - Exported `NO_SHEETS_MESSAGE` from `crates/emblem-engine/src/cmds/curtain.rs` so `ui/notice.rs` renders the OS-appropriate curtain refusal.
  - Added `Availability` + `Control::Unavailable(&'static str)` in `apps/emblem/src/ui/pages/settings.rs` dimming unsupported rows (`flags.web_inspector`, `flags.passwords`, `script_socket`, `shield`, `shield_paused_hosts`) with `"Not available on Windows yet"` and no live control; `emblem://passwords` shows `"Passwords are not available on Windows yet."` when `sign_in_forms` is absent on Windows.
- **`B-04` (single shortcut table & keymap-derived Windows menu hints):**
  - Consolidated `f5`, `ctrl-f5`, `alt-left`, `alt-right` into `win_accel::WINDOWS_EXTRAS` used by both `app.rs` and `win_accel.rs`, with a unit test validating command schemas, GPUI keystroke parsing, and zero collision with `Keymap::for_pc()`.
  - Derived every Windows App Menu hint in `apps/emblem/src/ui/win_menu.rs` from `Keymap::default().for_pc()` (`format_pc_accel`, `hint_for_command`, `hint_for_window`, `hint_for_system`) with `every_menu_hint_matches_pc_keymap`, and verified `space_menu::key_hint_for` against both Mac and PC keymaps.
- **`B-05` (Windows layout plan & chrome tests):**
  - Added `layout::Chrome::{Mac, Windows}` and `layout::plan_for` (`WIN_HEADER_ROW_H`, `WIN_COMPACT_LEADING_W`, `WIN_CAPTION_RESERVE_W`), `sidebar::top_row_metrics`, `win_caption::buttons`, and `foot::FootModel::bar_layout`, testing both Mac and Windows chrome on every OS and removing 7 scattered `cfg!(windows)` sites (`window.rs` 12 → 6, `foot.rs` 2 → 1).
- **`B-06` (stale docs, release-notes template, atomic screenshot, accurate capabilities):**
  - Updated `packaging/windows/build-release.ps1` release-notes template to reflect Downloads, Print, Fullscreen, PiP, Space shortcuts, hard reload, Default Browser, and New Tab Atelier Drawer.
  - Updated `Effect::CreateView` and `Effect::Screenshot` doc comments in `crates/emblem-engine/src/effects.rs`.
  - Upgraded `crates/emblem-web-wv2/src/snapshot.rs` to write into a unique temp file (`create_new(true)`) and atomically rename over destination while refusing symlinks/reparse points.
  - Set `Capabilities::user_scripts_at_start: false` and `Capabilities::kill_for_test: world.is_test()` in `crates/emblem-web-wv2/src/lib.rs`.
- **`B-07` (Windows engine parity fixes & decisions):**
  - Clipped page titles to `MAX_TITLE_CHARS = 1_000` in `crates/emblem-web-wv2/src/view.rs` (matching `emblem-web-wk`, verified in unit test + live `wv2.rs`).
  - Removed `globalThis.__emblemFind` from `crates/emblem-web-wv2/src/find.rs` fallback scripts, keeping fallback match index in Rust (`FindState::fallback_index`, R4).
  - Verified `process_name(pid)` equals `emblem.exe` (case-insensitive) in `crates/emblem-sys-win/src/app.rs::activate_pid` before `AllowSetForegroundWindow` / `EnumWindows`.
  - Documented the two WebView2 API differences cleanly in `docs/emblem/parity-mac-windows.md`: cached `pip_active` flag (`D-11`) and always-offered Download Pause (`D-13`).
- **Parity registry & gate (`docs/emblem/parity-mac-windows.md`, `docs/emblem/parity-sites.txt`):**
  - Added `D-20`, updated `D-04`, `D-06`, `D-11`, `D-13`, `D-19`, `G-02`, `G-05`, `G-10`, `G-13`, marked `B-01`..`B-07` fixed, and updated `parity-sites.txt` (net -3 OS branches: 263 → 260 across 33 files, 40 registry entries).
- **Test stability:** drained queued events before `document.exitPictureInPicture()` in `crates/emblem-web-wv2/tests/wv2.rs::html5_fullscreen_and_picture_in_picture` so a delayed `PipChanged(false)` from an earlier toggle cannot satisfy the later exit check prematurely.

## Numbers
- `powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1`: **ok** (`cargo fmt --all --check`, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`, `cargo xtask verify`, `cargo deny check licenses bans`).
- `cargo xtask verify`: `layers ok`, `never-abort ok`, `parity ok (260 OS branches in 33 files, 40 registry entries)`, `purity ok`, `unsafe ok`, `tests ok` (**2,786 passed, 0 failed, 22 ignored across 53 suites**), `commands-complete ok (129 commands)`.
- Live WebView2 integration suite (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`): **20 passed, 0 failed, 208 checks passed** (including `reload_from_origin_and_long_title_clip`, 9 checks, 417 ms).

## [decided-by-agent]
- Kept `emblem-blueprint`'s `FieldMeta` Mac strings verbatim and adapted them in `apps/emblem/src/ui/os_copy.rs` rather than adding OS branching to L1 `emblem-blueprint`, preserving L1 purity and every Mac blueprint test while guaranteeing via unit test that Windows sees zero Mac wording across `Settings::every_field()`.
- Implemented real CDP `Page.reload({"ignoreCache":true})` for `B-02` instead of downgrading `Ctrl+F5`/`Ctrl+Alt+R` to a plain reload, since WebView2 already uses CDP cleanly and live verification took one small test.
- Kept `pip_active` cached (`D-11`) and Download Pause always offered (`D-13`) rather than injecting a document-start script into every page (which would violate `pip.rs`'s zero-injection rule) or fabricating range headers WebView2 does not expose.

## Still open
- Mac controller verification of shared files listed in `docs/emblem/windows-status.md` (`Needs Mac verify`), and PR review/merge to `main`.
- Remaining Windows feature gaps in #65 (`G-01` Shield/Curtain, `G-02` remaining W4 page tools, `G-03` Passwords/Windows Hello, `G-04` updater, `G-05` script pipe, `G-06` recent-tab switcher hold, `G-07` menu-only items, `G-08` sleeping tab snapshot/scroll, `G-09` background-tab click / custom page menu, `G-11` multi-favicon, `G-12` Reduce Motion & app name for scheme, remaining `G-13` capability fields).
- Real-input Windows QA pass (#55) and repeatable benchmark comparison (#54).
- Four follow-up comments on #42 (if not yet mirrored into repo docs; `gh` CLI was unauthenticated locally).
