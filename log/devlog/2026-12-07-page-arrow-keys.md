# 2026-12-07: arrow keys in a page's text field typed a box (fix, Mac)

The owner reported it with two screenshots: in a page's text field (Google's search box) the left and
right arrow keys typed boxes instead of moving the caret. It is in every release (0.1.0, 0.1.1) and in
`main`; nothing to do with the open PRs.

## What it is

Not the tool and not WebKit: a bare `WKWebView` in a plain window, given the same key events, moves the
caret. The boxes are the control characters AppKit gives the arrow keys under some keyboard layouts
(`U+001C` left, `U+001D` right, ...; the page's own `input` event says `insertText` with that data).
The owner's Mac has the ABC and Thai layouts and Thai was selected; under ABC a real arrow key carries
`U+F702` and the bug does not show, which is why it went unseen.

Cause, found by building up a bare AppKit window until it did the same: AppKit offers every key to the
window's views as a key equivalent first, GPUIView before any other. For a key with no text and no
modifier but Fn, GPUI (`gpui_macos`, `handle_key_event`) runs the event through GPUIView's own
`inputContext` (`handleEvent:`) and answers "not handled". The key then reaches the page as a plain
`keyDown:`, and the page's text input sees an event the system has already interpreted: it takes it
for text. Trials (a bare window with a content view that is a text-input client and does or does not
call `handleEvent:`): the call is what breaks it; having the client does not. Skipping the key-equivalent
step for these keys with an event monitor only half fixed it, so it was not used.

## The fix

`emblem-sys-mac::key_guard`: GPUIView's class gets an `inputContext` that answers `nil` while another
view (a page) is the window's first responder, and NSView's answer otherwise. `HostView::attach`
installs it. GPUI reads a nil context as "no input method here". GPUI shortcuts are unaffected (they
run in the same step, before the context), and GPUI's own fields (address field, Settings search) have
their context as before. Not a patch to the pinned GPUI; remove `key_guard` when GPUI stops doing this.

## Checked

- Same hardware-like arrow events (Fn flag, ANSI keyboard type, characters left to the layout) under the
  Thai layout, in a test world with `keys.html` (a textarea that logs `keydown`, `input` and the
  codepoints of its value): installed 0.1.1 build `a b c X U+001C` (caret did not move, a box was typed);
  with the fix `a b X c`, the same as the bare `WKWebView`. Left, Right, Home, End all log `keydown`
  and none types a control character.
- The GPUI address field (⌘L): `abc`, Left, Left, `X` gives `aXbc` with the fix.
- `emblem-sys-mac` window test (WindowServer): two new checks, "GPUIView has no input context while a
  page has the keyboard" and "has its input context back when GPUI has the keyboard", pass in every
  run, and the existing "a GPUI cmd shortcut still fires while the page is first responder" still passes.
- That window test is flaky on this machine, with or without this change: unmodified `main` gave
  58/58 once and 56/58 and a strip-layout failure on the next two runs (overlay render count, the
  tab-strip filler, a press on the filler). Not looked into here.

## Not covered

A real keyboard: the events above are made by a tool. The owner should press the arrows in a page's text
field in the installed build to confirm. Windows has no GPUIView/NSTextInputContext; the Windows agent
should press the arrow keys, Home and End in a page's text field with a non-US layout selected.
