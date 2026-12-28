# 2026-12-28: several windows, the app (#29, second of two)

With Settings > Several windows on, `⌘N` opens a second window on the Mac. Each window has tabs of its own, its own Space and its own sidebar fold. Closing one leaves the others, closing the last one quits, and a relaunch brings every window back where it was. With the setting off (the default) nothing is different.

## What landed
- **`apps/emblem/src/ui/windows.rs`.** The state says which windows there are; this module opens and closes GPUI windows until they equal it. A window opened by a key, a menu, a script or the session comes the same way.
- **Whose state a window draws.** While a window behind draws, or follows a change, the state is pointed at it and then put back (`Engine::look_from`, `look_back`), so the tab row, the toolbar, the page slot and the internal pages did not have to learn about windows. If a draw ever fails half way, the next turn puts the state back (`look_ends`).
- **What is in front.** A press makes its window the front one before anything hears the press, so what is pressed in a window behind acts in that window. A key or a menu item first asks which window is active.
- **What there is one of** (the notice, the find bar, the asking pill, the save prompt, the list of accounts) is the front window's.
- **Menus:** File > New Window `⌘N` and Reopen Closed Window, Tabs > Move Tab to New Window, New Window in the Dock menu. They are there only with the setting on.
- **A moved tab keeps its page.** The window it left lets go of the page only if no other window has it (`host_view::take_out`), so nothing loads again.

## `[decided-by-agent]`
- A new window opens a step down and to the right of the last one; a saved place is made to fit the screen there is now.
- A window's place is written half a second after it stops moving, and only with the setting on.
- With the setting on a window is named after its page (Mission Control, the Window menu). A private page's window is "Emblem".
- The find bar closes when the person goes to another window.
- `Windows::host` is `true` on macOS only (`G-18`).

## Checked in the real app, in test worlds
Two and three windows, each with its own tabs and page (pictures looked at). A click and a right click in the window behind, then `⌘T` and `⌘W` there. Move Tab to New Window with the page asked for once by the test server, so no reload. The red button of the front window and of one behind. Reopen Closed Window. A new Space in one window while the others stay in theirs. The find bar open in one window and a click in the other. A relaunch: the same windows, places and front window. Turning the setting off with two open: refused, "Close the other windows first." Close Window with two (one stays) and with one (the app quits). Emblem 0.1.8 opens a session of several windows as its first one, and does not fail.

## Checked by breaking it
Twelve rules of this half, one at a time. The tests saw two. The other ten stood on hand tests only; each has a test now, and nine of those were broken again and seen. The tenth, that a moved page stays in its new window, is a check of the WindowServer test (`emblem-sys-mac --test window`), and it was seen to fail with the rule broken.

## Numbers
A debug build, one small page in each window, idle: CPU over 20 seconds 0.03 s with one window and 0.05 s with two; own memory 118 MB with one, 185 MB with two, 106 MB after closing the second. Not measured on a release build.

## Not run
- The asking pill, the save prompt and the list of accounts with two windows, in the real app. The code draws them in the front window only and makes them again when that changes.
- A link from another app, the Dock menu's New Window, a second screen, full screen with two windows.
- Windows: the shared crates are linted for it from the Mac, and CI builds the app. Nothing there changes (`Windows::host` is `false`).

## Still open
- Windows draws one window (`G-18`).
- A window that was on a second screen comes back on the main one: GPUI's places are relative to a screen, and which screen is not kept.
- A tab cannot be dragged from one window to another; Tabs > Move Tab to New Window is the way.
- A window moved in the last half second before quitting comes back where it was before that.
- An older Emblem that opens a session of several windows and saves it keeps only the first one.
