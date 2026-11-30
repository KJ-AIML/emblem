# 2026-12-01 — P7 Windows HTML5 element fullscreen & Picture-in-Picture

Branch: `win/fullscreen-pip` (from `origin/main` `db12632`, after PR #56 and PR #57).
Owner report (dogfooding `v0.1.0-win-preview.3` on YouTube):
1. Clicking YouTube's Fullscreen button left Emblem's left sidebar, top toolbar, and the Windows Taskbar visible around the video.
2. Picture-in-Picture (`Ctrl+Shift+P` / View menu) was disabled on Windows while working on macOS.

## Root causes
1. **HTML5 fullscreen (`ContainsFullScreenElementChanged` unwired):**
   - Unlike macOS `WKWebView` (where `setElementFullscreenEnabled(true)` spawns its own OS fullscreen window), Microsoft Edge WebView2 only fills its child container `HWND` and emits `ICoreWebView2::ContainsFullScreenElementChanged` expecting the host app to switch the main Win32 window to borderless monitor fullscreen and hide chrome/overlays.
   - Additionally, `gpui_windows` sets `SetPropW(hwnd, "NonRudeHWND", 1)` on custom-titlebar windows so Windows keeps the Taskbar visible over normal/maximized windows; entering fullscreen must temporarily remove `NonRudeHWND` and call `ITaskbarList2::MarkFullscreenWindow(hwnd, true)` so the Windows Taskbar drops behind the video cleanly.
2. **Picture-in-Picture (`Capabilities::pip` left `false` from W1):**
   - `emblem-web-wv2` returned `Capabilities::pip = false` and `Err("unsupported on Windows: PictureInPicture")` per the initial P7 plan.
   - Live probing against WebView2 Runtime `158.0.4370.45` confirmed `document.pictureInPictureEnabled === true` and that invoking `HTMLVideoElement.requestPictureInPicture()` via CDP `Runtime.evaluate({ userGesture: true, awaitPromise: true })` in an isolated world spawns a real visible top-level Windows `"Picture in picture"` floating window (`Chrome_WidgetWin_1`) — including on hidden background tabs (`float_on_leave`).

## What landed
- **Windows HTML5 element fullscreen (`crates/emblem-web-wv2/src/{lib.rs,view.rs}`, `crates/emblem-sys-win/src/{dock.rs,host_view.rs}`, `apps/emblem/src/ui/window.rs`):**
  - Registered `ICoreWebView2::add_ContainsFullScreenElementChanged` in `emblem-web-wv2::view` (wrapped in `wv::guard`), exposed `WvEngine::set_fullscreen_handler` and `WvEngine::exit_fullscreen(surface)`, and ensured `destroy`, `mark_crashed`, and `reset_for_new_environment` always notify exit (`false`) so the host window can never get stuck in fullscreen.
  - Added `dock::mark_fullscreen(hwnd, bool)` (`ITaskbarList2::MarkFullscreenWindow`) in `crates/emblem-sys-win/src/dock.rs`.
  - Added `HostView::set_element_fullscreen` and `HostView::on_fullscreen_exit` in `crates/emblem-sys-win/src/host_view.rs`:
    - Saves `GWL_STYLE`, `WINDOWPLACEMENT`, and `NonRudeHWND` (or detects existing borderless fullscreen via pure unit-tested helpers `fullscreen_style`, `restore_style_before_placement`, `is_already_borderless_fullscreen`).
    - Hides owned `Overlay` windows, suppresses hover-peek `WM_MOUSEMOVE`, removes `NonRudeHWND`, strips frame/caption/`WS_MAXIMIZE`, expands the main window to `GetMonitorInfoW().rcMonitor`, marks fullscreen via `ITaskbarList2`, and expands the WebView2 child `HWND` edge-to-edge `(0, 0, client_w, client_h)` with square corners over sidebar and toolbar (and keeps it synced on `WM_SIZE` / `WM_DISPLAYCHANGE`, skipping rounded corners in `set_corner_radius`/`set_round_top`).
    - On exit (Esc / page exit / tab switch / tab close / `focus_gpui` `Ctrl+L` / `Drop`), restores `NonRudeHWND`, `MarkFullscreenWindow(false)`, window style, and normal/maximized `WINDOWPLACEMENT`, resets cached page rects/regions so GPUI's next frame snaps the page back into `page_slot`, and calls `WvEngine::exit_fullscreen` when exited from the host side so page controls stay in sync.
  - Wired `set_fullscreen_handler` and `on_fullscreen_exit` inside the existing `#[cfg(windows)]` block of `WindowView::opened` in `apps/emblem/src/ui/window.rs` (zero macOS changes).
- **Windows Picture-in-Picture (`crates/emblem-web-wv2/src/{pip.rs,lib.rs,view.rs}`):**
  - Added `crates/emblem-web-wv2/src/pip.rs`: executes the same 5-word video selection & toggle script as `emblem-web-wk::pip` inside a per-request isolated CDP script world (`Page.createIsolatedWorld` + context-scoped `Runtime.addBinding` for `__emblemPipLeave` invisible to page scripts + `Runtime.evaluate({ userGesture: true, awaitPromise: true, returnByValue: true })`).
  - Wired `Effect::PictureInPicture`, `WebEvent::PipResult`, `WebEvent::PipChanged` (via `Runtime.bindingCalled`), `WebEngine::pip_active`, and flipped `Capabilities::pip = true` in `WvEngine`.
  - Enables `Ctrl+Shift+P` (`pip.toggle`, both GPUI and WebView2 `win_accel`), View menu **Picture in Picture**, Settings `float_on_leave`, and sleeper exemption automatically across Emblem.

## `[decided-by-agent]` calls
- **Expand the WebView2 child `HWND` edge-to-edge inside `HostView` rather than mutating GPUI `layout.rs`:** keeps macOS completely untouched (only a `#[cfg(windows)]` wiring block in `window.rs`), avoids any flicker or GPUI fullscreen-state desync, and handles both normal and already-maximized windows cleanly via `WINDOWPLACEMENT` + `NonRudeHWND` + `ITaskbarList2::MarkFullscreenWindow`.
- **Use per-request CDP isolated world + `executionContextId`-scoped `Runtime.addBinding` for PiP:** injects nothing at document-start into pages that never use PiP, isolates the leave callback from untrusted page scripts (`typeof window.__emblemPipLeave === "undefined"`), and works identically for `Ctrl+Shift+P` and background-tab `float_on_leave`.

## Verification
- Unit tests (`emblem-sys-win` + `emblem-web-wv2`): new `element_fullscreen_style_helpers_preserve_window_and_maximize_state`, `parse_eval_answer_maps_five_words_and_rejects_noise`, `leave_binding_event_checks_exact_name_and_payload` all passed.
- Live WebView2 integration suite (`cargo test -p emblem-web-wv2 --test wv2 --locked -- --ignored`): **18 passed, 0 failed, 192 checks passed, 0 failed**, including new `html5_fullscreen_and_picture_in_picture` (19 checks: `Capabilities::pip`, `NoVideo`, `Started`, real visible `"Picture in picture"` window verified during probe, isolated-world binding check `VIDEO:undefined`, forged `leavepictureinpicture` immunity, `Stopped`, `only_start` + page exit `PipChanged(false)`, hidden-tab `float_on_leave`, `ContainsFullScreenElementChanged(true)`, `exit_fullscreen` -> `false`, and `DestroyView` while fullscreen -> `false`).
- Full Windows CI gate (`powershell -ExecutionPolicy Bypass -File scripts\ci-local.ps1`): **`ci-local: ok`** — `cargo fmt --all --check` ok, `cargo clippy --workspace --exclude emblem-sys-mac --exclude emblem-web-wk --all-targets --locked -- -D warnings` ok, `cargo xtask verify` ok (`layers ok`, `never-abort ok`, `purity ok`, `unsafe ok`, `tests ok`: **2,737 passed, 0 failed, 20 ignored** across 53 suites, `commands-complete ok (128 commands)`, `verify: OK`), `cargo deny check licenses bans` ok (`bans ok, licenses ok`).

## Still open
- Mac verification of the single shared file (`apps/emblem/src/ui/window.rs`, Windows-only `#[cfg(windows)]` block) under `cargo fmt --all --check`, `cargo clippy --workspace --all-targets -- -D warnings`, and `cargo xtask verify`.
- Owner live check on YouTube (click Fullscreen / `F`, verify zero sidebar/toolbar/Taskbar and clean `Esc` restore from both normal and maximized windows; press `Ctrl+Shift+P` to float/unfloat YouTube video in PiP).
- Continue Mac's #42 order: **#55** real mouse/keyboard + Thai IME + DPI/path QA pass before `v0.1.0-win-preview.4`, then **#54** repeatable Benchmark v2.
