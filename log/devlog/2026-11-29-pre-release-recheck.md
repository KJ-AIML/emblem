# 2026-11-29: the pre-release recheck of the whole app (real mouse and keyboard)

After the card bug the owner asked for a full recheck before 0.1.0. Four agents drove the release candidate (`dist/Emblem.app` built from `rc/0.1.0`, copied to `/tmp/emblem-qa/`) in test worlds `qa-*` with a real mouse and keyboard (`poke`: HID events, frontmost-checked, window-only screenshots) and read the code for each failure. About 150 controls: tabs, sidebar, address field and suggestions, bookmarks bar, history, spaces and profiles, Settings, Downloads, JavaScript dialogs, basic-auth, passwords, cards, pop-ups, find, zoom, print, reader, picture in picture, hide part of a page, context menus, About, Welcome, light mode.

## Result
- No second control of the "answers the keyboard, not the mouse" class. The one the owner found was the only one.
- Defects found and what became of each (the owner decided on 2026-11-29 to fix them before the release, not to list them):
  - No feedback when a page cannot be loaded (wrong address, server down): `fix/load-failed-notice`.
  - Rename Tab… and Pin or Unpin Tab greyed out after leaving the new-tab page or a Settings search box (F2): fixed here, below.
  - × on the "Click what you want to hide" notice left the element picker on (F-A): fixed here, below.
  - Open Link/Image in New Window counted as a blocked pop-up; Download Linked File/Image did nothing; `window.open` after Always allow; blocked bar refresh: `fix/context-menu-popups`.
  - Cmd-W with the About panel key closed a browser tab; `emblem://nonsense` was sent to the search engine; the first run left a blank tab next to Welcome; Esc on the tab-position list; the delete-password card did not name the entry; Hidden page rows cut mid-word: `fix/small-ui`.
  - Pause on a download whose server cannot resume ended as Failed; a download starting gave no sign; Settings did not scroll to its end with the bookmarks bar on; Settings had no keyboard operation: `fix/downloads-settings`.
- Found by reading, not by the agents: the bundle's `Info.plist` had no `NSLocalNetworkUsageDescription` (macOS asks "find devices on local networks" for a page on the LAN, with no sentence of ours), and the binary carried the build machine's home folder. The owner approved the gate-file edits on 2026-11-29: `xtask/src/bundle.rs` now writes the usage sentence and builds the bundle with `--remap-path-prefix=$HOME=/home/user` (`bundle_rustflags`, tested); the workspace licence is MIT (cherry-picked from `rel-docs`, with `scripts/notices.sh` and the `deny.toml` comment that the switch needs; `cargo deny check licenses bans` and `notices.sh --check` pass).

## F2: Rename Tab… greyed out
GPUI enables a menu item exactly when something on the dispatch path listens for its action. "Rename Tab…" and "Pin or Unpin Tab" are listened for on the window root div. With the keyboard still on a page box that is no longer drawn (the new-tab page's search box, a Settings search field) GPUI builds the dispatch path from the root node, which does not include the root div, so both items go grey until a click in the page. Repro 3 of 3: be on the new-tab page, click another tab's row. Fix: `WindowView::browser_changed` gives the keyboard to the page when the selected tab or space moved and no address edit is going (`focus_is_orphaned`; an edit that goes stale was already handled by `edit_is_stale`). Test: `the_keyboard_is_given_to_the_page_when_the_selection_moves_off_a_page_that_had_it` (mutation: `focus_is_orphaned` always false fails it).

## F-A: × on the picking notice
`Browser::dismiss_notice` took the words down and never ended `pick_wait`; the page still had the picker, and the next click hid a whole `<main>` (recoverable from `emblem://hidden`). Now × on that notice, and only that one, runs `curtain.pick` again, which is how the engine cancels a pick (a second ⇧⌘H); `settle` then takes the notice down. Test: `the_cross_on_the_picking_notice_ends_the_pick`.

## Round 2: the fixes were driven again (pass C), and one of them was a release-blocker
The owner chose to fix, not to list. Four fix agents worked in separate worktrees (`fix/load-failed-notice`, `fix/context-menu-popups`, `fix/small-ui`, `fix/downloads-settings`; each has its own devlog), the branches were merged into `rc/0.1.0`, `cargo xtask verify` and all 143 live WebKit tests passed, and a fifth agent drove every fix and a regression sample with the real mouse (pass C, release candidate `rc2`).

- **Release-blocker found in a fix:** the F-D fix (⌘W with the About panel in front) decided by the key window's class name and treated everything that was not `GPUIWindow` as a closable panel. At run time the browser window's class is `NSKVONotifying_GPUIWindow` (something observes it with KVO), so ⌘W and File > Close Tab closed the whole browser window and left the process with no window. Its unit test used class names the agent had made up. Fixed: the default is the tab; a panel closes only when the key window is a plain `NSPanel` (the About panel's real class, checked with a one-off AppKit program), looking past KVO's `NSKVONotifying_` prefix; sheets and open or save panels do nothing. New WindowServer checks in `crates/emblem-sys-mac/tests/window.rs` use the real GPUI window (with and without a KVO observer) and a real `NSPanel`.
- Tab did nothing in the Add password form (`InputEvent::Next => {}`): a password typed after a Tab landed in the site field in plain text. Fixed: Tab walks site, username, password and wraps (`next_field`).
- Esc on an open Settings picker left the keyboard on options that are no longer drawn (the same family as F2): `picker_key` now hands it back to the page.
- Everything else pass C found is in `docs/emblem/known-issues-0.1.0.md`.
- Pre-existing, not touched: the WindowServer check "strip: when the tabs fill the row they share it" fails on the tree before this round too (tabs 216/217 pt).
- Lesson: a fix is not done until it is driven in the real app. The pure-function test of F-D passed with invented inputs; only the real window showed the class.

## Why the tests did not see these
The same reason as the card bug: the window's behaviour is checked through pure functions and source text, and the bench has no mouse. The fix agents of this round were told to test behaviour, and to mutation-check each test.

## Still open
- [decided-by-agent] Add click and menu commands to the script socket (test worlds only) so an automated run can drive cards, menus and popovers end to end.
- The release candidate must be rebuilt from the merged tree (with `RUSTFLAGS=--remap-path-prefix=$HOME=/home/user` so the home path is not in the binary) and driven again for the fixed areas before the owner signs it.
