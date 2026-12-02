# 2026-12-01 — P7 Windows Print (`Ctrl+P`), Space switching (`Alt+1..9` / Mouse 4-5), & sleeping-tab wake reliability

Branch: `win/fix-print-spaces-sleep` (from `origin/main` `1d92873`, after PR #58 / `v0.1.0-win-preview.4`).
User/dogfooding report on Windows `v0.1.0-win-preview.4`:
1. Pressing `Ctrl+P` did not open Print (only WebView2 right-click → Print worked).
2. Switching Spaces on Windows had no working keyboard shortcuts (`space_menu` displayed Mac `^1`, `^2`, `^3` glyphs, while `Ctrl+1..9` switched tabs), and Mouse 4 / Mouse 5 (`XBUTTON1`/`XBUTTON2`) over the sidebar did not step Spaces.
3. Waking a sleeping tab frequently surfaced a red connection/load error notice.

## Root causes
1. **`Ctrl+P` Print (`Effect::Print`):** `Keymap::for_pc()` and `win_accel` intercepted `Ctrl+P` and dispatched `page.print` → `Effect::Print`, which `emblem-web-wv2` still rejected with `"unsupported on Windows: Print"`.
2. **Windows Space switching:**
   - `Keymap::for_pc()` translated `tab.selectIndex` (`cmd-1`..`cmd-9` → `ctrl-1`..`ctrl-9`) before `space.enterIndex` (`ctrl-1`..`ctrl-9`), so `claim_accel()` dropped all 9 `space.enterIndex` chords as colliding — leaving zero Space shortcuts on Windows.
   - `apps/emblem/src/ui/space_menu.rs::key_hint` hardcoded macOS `\u{2303}` (`⌃1`..`⌃9`) unconditionally.
   - `apps/emblem/src/ui/sidebar.rs` had no `MouseButton::Navigate(NavigationDirection::Back | Forward)` listener, even though `gpui_windows` already maps `WM_XBUTTONDOWN` (`XBUTTON1`/`XBUTTON2`) to `MouseButton::Navigate`.
3. **Sleeping-tab wake & false red `LoadFailed` notices (`emblem-web-wv2`):**
   - `view.rs` `NavigationCompleted` never inspected `ICoreWebView2NavigationCompletedEventArgs2::HttpStatusCode`, so any HTTP 4xx/5xx server response (`IsSuccess == false`, `WebErrorStatus == UNKNOWN`, `HttpStatusCode >= 400`) emitted a bogus `WebEvent::LoadFailed` (red notice bar), unlike macOS `WKWebView` which only reports provisional transport failures.
   - `View::new` pre-seeded `inner.last_url` to `initial_url` before any commit occurred, suppressing `WebEvent::Committed` when a waking/retrying load committed to the same URL (preventing `BrowserState` from clearing `tab.failed`).
   - Transient wake drops (`DISCONNECTED` / `CONNECTION_RESET` / `ERROR_HTTP_INVALID_SERVER_RESPONSE`, e.g. `ERR_NETWORK_CHANGED` or stale socket pool after OS idle) had no one-shot recovery on `RestoreView`, and a `CreateCoreWebView2Controller` failure on a stale environment after all prior controllers closed left the waking view stranded.

## What landed
- **Windows `Ctrl+P` Print (`crates/emblem-web-wv2/src/{lib.rs,view.rs}`, `apps/emblem/src/ui/win_menu.rs`, `apps/emblem/src/win_accel.rs`):**
  - Wired `Effect::Print { tab }` in `WvEngine` to `ICoreWebView2_16::ShowPrintUI(COREWEBVIEW2_PRINT_DIALOG_KIND_BROWSER)` (synchronously when ready, queued as `PendingOp::Print` if still initializing; returns `Err` when `tab` has no view).
  - Added `Print…` (`Ctrl+P`) to the Windows App Menu (`win_menu::rows_for`) and covered `Ctrl+P` in `win_accel` unit tests.
- **Windows Space shortcuts, menu hints, & sidebar Mouse 4 / Mouse 5 (`crates/emblem-blueprint/src/keymap.rs`, `apps/emblem/src/ui/{space_menu.rs,sidebar.rs,tab_row.rs}`, `apps/emblem/src/{app.rs,win_accel.rs}`):**
  - Updated `Keymap::for_pc()` to map `space.enterIndex` (`ctrl-1`..`ctrl-9`) → `alt-1`..`alt-9` (preserving `ctrl-1`..`ctrl-9` for `tab.selectIndex`) and add `ctrl-alt-left` / `ctrl-alt-right` for `space.prev` / `space.next` (zero changes to macOS `Keymap::default()`; all 11 chords respect `flags.spaces` / R6 via `silent_without_spaces` in both GPUI and `win_accel`).
  - Added `space_menu::key_hint_for(index, pc)` showing `Alt+1`..`Alt+9` on Windows and `⌃1`..`⌃9` on macOS.
  - Added `sidebar::space_nav_command` and wired `MouseButton::Navigate(Back | Forward)` under `guard_hook` on `#sidebar` (both normal sidebar and hover-peek panel, gated on `flags.spaces`, leaving main-page WebView2 Back/Forward untouched). Extended `tab_row::tests::every_hook_of_the_rows_and_the_sidebar_is_guarded` to recognize `MouseButton::Navigate(Back | Forward)` prefixes.
- **Sleeping-tab wake & `LoadFailed` fixes (`crates/emblem-web-wv2/src/{nav.rs,view.rs,lib.rs}`):**
  - Read `ICoreWebView2NavigationCompletedEventArgs2::HttpStatusCode` in `NavigationCompleted`; any `http_status >= 100` returns `None` from `nav::load_failure` (matching WebKit parity).
  - Split `ViewInner::seeded_url` from committed `last_url` (and ignored synthetic initial `about:blank` in `SourceChanged` before first real commit) so `WebEvent::Committed` always fires on wake and post-failure retries while pre-commit sleep still preserves the URL in `Nap`.
  - Added strictly one-shot `NavTracker::arm_restore_retry()` (armed only for `Effect::RestoreView` with a URL, spent on first completion or crash — never a loop) for transient `DISCONNECTED` / `CONNECTION_RESET` / `ERROR_HTTP_INVALID_SERVER_RESPONSE` (`http_status == 0`).
  - Added one-shot environment restart recovery (`on_controller_failed`) when `CreateCoreWebView2Controller` fails for a live view, failing cleanly (`LoadFailed` + `LoadFinished`) if the second attempt also fails instead of stranding the tab.

## `[decided-by-agent]` calls
- **Map Windows Space shortcuts to `Alt+1`..`Alt+9` and `Ctrl+Alt+Left`/`Right` inside `Keymap::for_pc()`:** keeps `Ctrl+1`..`Ctrl+9` on tabs (Windows browser muscle memory), leaves `Alt+Left`/`Right` on page Back/Forward, causes zero collisions across all flag combinations, and leaves macOS `Keymap::default()` completely unchanged.
- **Wire Mouse 4 / Mouse 5 (`MouseButton::Navigate`) on `#sidebar` cross-platform:** `gpui_macos` and `gpui_windows` both emit `MouseButton::Navigate(Back | Forward)`, so binding it unconditionally (gated on `flags.spaces`) works identically on both platforms and inside the hover-peek panel with zero `#[cfg]` divergence.
- **One-shot retry only on `RestoreView` transient transport drops (`DISCONNECTED` / `CONNECTION_RESET` / `ERROR_HTTP_INVALID_SERVER_RESPONSE`):** prevents false red notices on stale sockets / brief wake reconnects without ever looping or hiding persistent DNS/refused/offline failures.

## Verification
- Live WebView2 integration suite (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`): **19 passed, 0 failed, 199 checks passed, 0 failed**, including new `print_ui_and_http_error_no_false_load_failed` (6 checks: `Effect::Print` error on missing tab, HTTP 404 renders body with zero `LoadFailed`, `Effect::Print` on live view succeeds via `ShowPrintUI`) and extended `sleep_and_restore_preserves_url_and_blank_ends_load` (11 checks, verifying `WebEvent::Committed` fires on restore).
- Full Windows CI gate (`powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1`): **`ci-local: ok`** — `cargo fmt --all --check` ok, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings` ok, `cargo xtask verify` ok (`layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `tests ok`: **2,742 passed, 0 failed, 21 ignored** across 53 suites, `commands-complete ok (128 commands)`, `verify: OK`), `cargo deny check licenses bans` ok (`bans ok, licenses ok`).

## Still open
- Mac verification of shared files (`crates/emblem-blueprint/src/keymap.rs`, `apps/emblem/src/{app.rs,win_accel.rs}`, `apps/emblem/src/ui/{sidebar.rs,space_menu.rs,tab_row.rs,win_menu.rs}`) under `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo xtask verify`.
- Owner dogfood check of `Ctrl+P` Print, `Alt+1..9` / `Ctrl+Alt+Left`/`Right` / sidebar Mouse 4 & 5 Space switching, and sleeping-tab wake on Windows 11.
- Continue Mac's #42 order: **#55** remaining QA items (Thai IME, DPI/path) and **#54** repeatable Benchmark v2.
