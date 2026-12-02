# 2026-12-02: macOS element fullscreen left a black Space (a video's full-screen button)

The owner, on 0.1.1: a YouTube video's full-screen button animated to a new Space that stayed black, while the video went on playing in the window left behind (the Windows side had its own fix, `win/fullscreen-pip`, PR #58; this one is macOS only).

## Cause
Element fullscreen is WebKit's own (`WKPreferences.elementFullscreenEnabled`, `config.rs`): `WKFullScreenWindowController` takes the `WKWebView` out of its superview (our page container) and puts it in a full-screen window of its own. `HostView::place` runs on every GPUI frame from the page slot's prepaint and, when the page view is not a descendant of its container, adds it back. So the next frame took the web view back from the full-screen window: the page stayed in the Emblem window, the full-screen window was left empty and black. Seen failing first in the real window test (a view put in another window was back in the container after `place`).

## Fix [decided-by-agent]
`emblem-sys-mac/src/host_view.rs`: `held_by_webkit(view, our_window)`; `place` leaves such a view alone (it still keeps the container's frame current). A view is held when it is in a window other than ours, or when it answers `-[WKWebView _isInFullscreen]` with YES (asked only after `respondsToSelector:`; true from the request until the exit is done, so the moment between the request and the move is covered too). When WebKit gives the view back to the container, `place` fits it to the slot again as before. No change in `emblem-web-wk` and none on Windows.

## Verification
- `tests/window.rs` (a real GPUI window, `cargo test -p emblem-sys-mac --test window -- --ignored`): two new checks, "place leaves a view that WebKit put in its own window there" (red before the change, green after) and "after the exit the view is in its container and fills it again". 58 checks pass.
- Driven in the real app (a throwaway test world, a local page with a video and a button that calls `requestFullscreen()`, a real mouse click, real WebKit): the full-screen window shows the video; Escape returns to the window with the page intact (`fullscreenchange` fired, the video playing). Not run: the same page on the build without the change (the unit test shows the cause); YouTube itself (needs the network and an account state: the owner's own check on the next build).

## Still open
- Not done here: Space/Mission Control, an external display, a second full-screen app, picture in picture started while in fullscreen. The first real YouTube check is the owner's.
- The Windows parity table (`docs/emblem/parity-mac-windows.md`, PR #62) lists element fullscreen on the Mac as unchecked: update it when #62 lands.
