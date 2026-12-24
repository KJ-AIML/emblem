# 2026-12-24: an agent's click in a tab opened behind is a real click (Windows, found in #103)

Branch `fix/win-agent-unsized-tab`, from `main` 9f2feb5. Windows agent.

## What was wrong
Agents open their tabs behind. On Windows such a tab had a 1 x 1 page until it was first shown (a
minimised window does the same to its pages), so:
- a click could not be aimed. It was sent as a script's click, `is_trusted: false`, which also skips the
  check that nothing covers the target: **a button under a cookie banner was clicked**;
- a key press answered `is_trusted: true` and never arrived;
- in a hidden tab that did have a size, each click waited 5 s.

## What landed (`emblem-web-wv2` only)
- `view.rs`: a page nobody has sized gets 1280 x 800 before an agent uses it, the Mac's size.
- `agent.rs`: Chromium drops input to a document it has never drawn, so an off-screen document is drawn
  once first, by a picture nobody keeps. It waits 1.5 s at most: a page with nothing new to draw
  answers only when something changes.
- `agent.rs`: the mouse move before a press is no longer waited for. A hidden page makes no frame to
  answer it, which was the 5 s.
- `later.rs`: the one-shot timer, the same file as in #150.
- The live suite had no agent case. New: `agent_acts_on_a_tab_never_shown` (fails without the fix).

## Mac
No Mac code changed. It gives a page with no size 1280 x 800 (`agent_input.rs`), and its native events
reach hidden pages.

## [decided-by-agent]
- Draw by picture, not by showing the page or by focus emulation: both tell the page it is visible, which
  the owner ruled out for hidden tabs. Not `--allow-pre-commit-input` either: it lifts a protection for
  every page.

## Numbers
- `ci-local.ps1`: 3,240 passed, 0 failed, 29 ignored; parity ok (172 OS branches in 33 files, 42 registry entries).
- The whole live WebView2 suite: 26 tests passed, 270 checks, 0 failed.
- Four actions in a tab never shown: 0.7 to 1.9 s. One click used to wait 5 s.
- `emblem-mcp` on the app (debug build), the #103 list: 40 of 40 with the window open. Minimised, 36 pass
  and the pictures with marks fail: nothing is on screen to picture.

## Still open
- Shared code, not fixed: a click that opens a dialog answers "timed out" after 10 s, because the snapshot
  after it waits for the page the dialog blocks. `handle_dialog` then works. The Mac's code reads the same.
- Shared code: `emblem-mcp` replaces the engine's `obscured: dialog "Cookie consent"` with a fixed sentence,
  so an agent is not told why its click was refused.
- An element that stays outside the view still gets a script's click without the cover check, on both systems.
