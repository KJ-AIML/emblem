# 2026-12-03: Windows polish (#42) & parity gaps (`G-06`–`G-13`, `#55` QA) (`win/polish-and-parity-gaps`)

Following PR #67 (`22c89e2`), resolved the remaining `#42` New Tab / Welcome Mac width follow-ups, implemented Windows parity gaps `G-06`, `G-07`, `G-08` (scroll capture/restore), `G-09`, `G-11`, and the `G-13` audit from `#65`, and ran the first scripted + visual release QA pass (`#55`) on `target\release\emblem.exe --world qa-win`.

## What landed
- **Track 1 — `#42` New Tab polish & Welcome Screen 2 Mac tab widths:**
  - Restored Mac top-tab preview widths `[120., 104., 104.]` alongside Windows `[112., 96., 96.]` in `apps/emblem/src/ui/pages/welcome.rs` (`PreviewChrome::top_tab_widths`).
  - Added zero-unsafe PNG/JPEG/WebP header validation enforcing `MAX_WALLPAPER_DIM = 8_192` (`WallpaperError::DimensionsTooLarge`) in `apps/emblem/src/ui/pages/newtab_canvas.rs` for both `import_wallpaper` and `load_wallpaper`.
  - Updated `apps/emblem/src/ui/pages/newtab.rs` so `+ Add shortcut` stays hidden at rest when the Customize drawer is closed (`shows_add_tile`), shortened `prompt_for_paths` to `"Choose"`, and kept a dark pill behind shortcut labels over custom wallpapers.
- **Track 2 — Windows parity gaps (`#65`):**
  - **`G-06` (closed):** Added transient `WH_KEYBOARD_LL` + `WH_MOUSE_LL` monitoring in `crates/emblem-sys-win/src/key_watch.rs` active only while switching (`Ctrl+Tab` hold), guarded by `trampoline::guard` with zero hooks at rest.
  - **`G-07` (partial):** Extended `apps/emblem/src/ui/win_menu.rs` and `apps/emblem/src/ui/window.rs` with `TogglePin`, `RenameTab`, `Duplicate Tab`, `Close Other Tabs`, `Copy Clean Link`, `Copy as Markdown Link`, and `Move Tab to <Space>`.
  - **`G-11` (closed):** Added isolated-world CDP collector (`crates/emblem-web-wv2/src/{cdp,collect,pip,view}.rs`, `"emblem-icons"`) reading up to 16 `<link rel=icon>` / `apple-touch-icon` links on `NavigationCompleted` and `View::adopt` for non-private tabs only (R4), with `FaviconUri` fallback. Added live WebView2 test `icon_links_collector_returns_declared_icons_and_skips_private`.
  - **`G-09` (partial):** Added `gesture::is_background_open` for `Ctrl`/middle-click background opens and `ICoreWebView2_11::add_ContextMenuRequested` (`crates/emblem-web-wv2/src/context_menu.rs`), filtering Edge-only/broken items and adding `"Open Link/Image/Video/Audio in New Tab"` plus safe link/media save via `TrustTracker::expect_url_only` in `crates/emblem-web-wv2/src/download.rs`.
  - **`G-08` (partial, ADR-001 §4 ceiling for history):** Added `crates/emblem-web-wv2/src/scroll.rs` and deferred view retirement (`BeginRetiring` hiding HWND via `ShowWindow(SW_HIDE)`, setting `LOW` memory target, `RETIRE_TIMEOUT = 2 s`, and destroying controller via `PostMessageW(hwnd, WM_APP_RETIRE_DONE, ...)` rather than synchronous close inside CDP `Invoke` or reparenting to `HWND_MESSAGE`). On wake, `scroll::restore_isolated` restores CSS scroll position once per `scroll_nav_seq`. Added live WebView2 test `sleep_and_restore_preserves_scroll_position`.
  - **`G-13` (closed / audited):** Audited all 10 `Capabilities` fields in `crates/emblem-engine/src/ports.rs` and Settings/flag gating, documenting exact parity in `docs/emblem/parity-mac-windows.md`.
- **`#55` Windows QA pass & regression fix (`docs/emblem/windows-qa-2026-12-03.md`):**
  - Caught Mac wording (`"Press Return to search or open an address"`) in Windows `PrintWindow` screenshot of `New Tab`; added `newtab_hint` to `apps/emblem/src/ui/os_copy.rs` (`"Press Enter..."` on Windows, `"Press Return..."` on Mac) wired via `hint_for` in `apps/emblem/src/ui/pages/newtab.rs` (`D-20`) with regression coverage.
  - Executed runnable release checks (`--world qa-win`): fresh Welcome Screen 1, second-launch New Tab hint, loopback HTTP load & child HWND bounds, second-instance HTTP & non-ASCII Thai `.html` (`WM_COPYDATA`) handoff, `javascript:` scheme refusal, narrow/maximized/minimized/restored geometry, `WM_CLOSE` session restore, and R9 profile isolation.

## Numbers
- `powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1`: **ok** (`cargo fmt --all --check`, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings`, `cargo xtask verify`, `cargo deny check licenses bans`).
- `cargo xtask verify`: `layers ok`, `never-abort ok`, `parity ok (260 OS branches in 33 files, 40 registry entries)`, `purity ok`, `unsafe ok`, `tests ok` (**2,801 passed, 0 failed, 24 ignored across 53 suites**), `commands-complete ok (129 commands)`.
- Live WebView2 integration suite (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`): **22 passed, 0 failed, 228 checks passed, 0 checks failed** (including `icon_links_collector_returns_declared_icons_and_skips_private` 9 checks / 763 ms and `sleep_and_restore_preserves_scroll_position` 11 checks / 538 ms).
- `#55` release QA (`target\release\emblem.exe --world qa-win`): **9/9 runnable automated/visual checks PASS**, `D-20` `newtab_hint` fixed; physical `SendInput` checks **BLOCKED** by isolated sandbox desktop (`ThreadDesktop = exebox-...`, `OpenInputDesktop = Default`, `SendInput cb=40 -> sent=0, err=5 ERROR_ACCESS_DENIED`).

## [decided-by-agent]
- Deferred retired controller destruction (`WM_APP_RETIRE_DONE` via `PostMessageW`) while keeping hidden HWNDs under the parent window with `ShowWindow(SW_HIDE)` rather than synchronous `Close()` inside CDP completion COM `Invoke` or reparenting to `HWND_MESSAGE`, eliminating `STATUS_ACCESS_VIOLATION` (`0xc0000005`) in `EmbeddedBrowserWebView.dll`.
- Bounded `TrustTracker::expect_url_only` to explicit download-target URLs when authorising context-menu saves instead of host-wide trust, so a saved link cannot silently authorize an unrelated script-triggered download on the same origin.
- Stopped physical desktop `SendInput` automation rather than bypassing `exebox` desktop isolation, recording exact `BLOCKED` and Not Covered items with a manual owner checklist in `docs/emblem/windows-qa-2026-12-03.md`.

## Still open
- Mac controller review & CI verification on shared UI files (`docs/emblem/windows-status.md` `Needs Mac verify`) and PR merge to `main`.
- Interactive unlocked-desktop Windows QA checks (`#55`: `SendInput`/physical `Ctrl+Tab`, Welcome Screen 2 click-through, Atelier drawer clicks, `G-07`/`G-09` menus, Thai IME candidate window positioning, multi-monitor DPI transitions, Windows 10 22H2).
- Remaining `G-xx` gaps (`G-01`..`G-05`, remaining `G-07` Share/PDF/Save/History/Bookmarks lists, `G-08` snapshot cover & ADR-001 history ceiling, `G-09` Share/Look Up, `G-12`, and repeatable benchmark `#54`).
