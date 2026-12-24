# 2026-12-24: split view on Windows, clicks and full screen (Stream C, #102)

Branch `win/split-c`, from `main` 9f2feb5. Windows agent. One code file: `crates/emblem-sys-win/src/host_view.rs`.

## What landed
- **A click belongs to the page under it.** `WM_PARENTNOTIFY` named the first visible page. It now
  looks the point up with the pure `page_at`; a click in the gap names no page. A page in element
  full screen is in front of the others, so it is looked up first.
- **Placing one page no longer ends the other's full screen.** Only the full-screen page being hidden,
  removed or pruned does (pure `ends_fullscreen`). The other pane is placed behind it, or it would
  cover the video.
- **An older bug, fixed on the same path.** Choosing another tab while a page was in element full screen
  left pages at the full-screen size (2352x1396 in a 1200x800 window). It happens on `main` with a
  single tab too. The window's restored size reached GPUI inside its own frame, and GPUI drops it
  there; the host now posts the size again afterwards.

## Mac
No Mac code changed. The Mac's split view already works (#97), and WebKit makes its own full-screen
window (D-10).

## Checked in the real app (debug build, a test world, clicks and Esc posted to the window)
- A click in each page focuses it and the marker follows. By point: 7 of 7, and the gap changes nothing.
- Full screen in the right pane stays and is in front; Esc returns to the pair, also from a maximised
  window. Another tab chosen during full screen, then back to the pair: right sizes, normal and maximised.
- Divider drag, window resize, swap and separate.
- The pair comes back after a quit and restart, both pages active.
- A private pair: neither address is in any file of the profile after a quit.

## [decided-by-agent]
- The older size bug is fixed here, not in its own PR: same file, same path, and easier to hit with two pages.

## Still open
- Not checked, they need a real keyboard or mouse: Ctrl+Alt+N, Ctrl+Left and Ctrl+Right by word in text boxes,
  an AltGr layout, a divider double-click.
- Not checked: a second monitor, Close Both Pages, the App Menu rows, a release build, memory numbers.
- The flag `split_view` stays off by default. Turning it on for Windows is the owner's call.

## Numbers
- `ci-local.ps1`: 3,243 passed, 0 failed, 28 ignored; parity ok (172 OS branches in 33 files, 42 registry entries).
- Live WebView2 test `html5_fullscreen_and_picture_in_picture`: 19 checks passed.
