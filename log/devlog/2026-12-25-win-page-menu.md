# 2026-12-25: the page's right-click menu in Emblem's own style on Windows (#154)

Branch `win/154-context-menu`, from `main` 0722fdf. Windows agent. Design:
`docs/emblem/design/win-context-menu.png`.

## What landed
- The Win32 popup (`TrackPopupMenuEx`) is gone. `emblem-web-wv2::context_menu` hands the app a
  `PageMenu` (WebView2's rows, where, and a `MenuAnswer`), and `ui::page_menu` draws it in an overlay
  above the page, with the tokens of `ui/theme.rs` and `ui/popover.rs`, light or dark.
- The rows, Emblem's own items, the deferral and `SelectedCommandId` are as before. `MenuAnswer::pick`
  takes only an enabled command that this menu offered. A picked Save trusts only its own URL; an
  answer that is dropped picks nothing and trusts nothing.
- Submenus open to the right, or to the left at the window's edge. Arrows, Enter, Esc and the access
  letters work. Which panels are open, what a key does and where a panel goes is a pure, tested model.
- `emblem-sys-win::outside_watch`: a `WH_MOUSE_LL` hook that lives only while a menu is open. A wheel
  turned over a page changes no focus, so nothing else says the menu should close. It takes no event.

## `[decided-by-agent]`
- One overlay holds the menu and its open submenus, made when it opens and closed after it: no menu,
  no window, no hook.
- The page gets the keyboard back before WebView2 hears of the pick: Copy and Paste act on what has it.
- A submenu opens 180 ms after the pointer settles on its row, at once on a click or Right.
- Without a handler WebView2 shows its own menu. When the overlay cannot be made there is no menu, the
  log says why, and WebView2 hears that nothing was picked.
- Esc closes the whole menu, not one level; Left closes one level.

## Mac
No change: it keeps macOS's own menu (`G-09`). Two OS branches more in shared code, both `G-09`
(`ui/mod.rs`, `ui/window.rs`).

## After the Mac side's review
- **The keyboard kept its row only sometimes** when a submenu opened to the left: the overlay moves
  under a resting pointer, and Windows tells of that as a move. Seen 1 time in 3 with a real mouse.
  `Menu::hover` now compares the pointer's place in the main window. 8 of 8 with the fix.
- **A key ends the wait** of the row the pointer was on, so its submenu no longer opens unasked.
- **A click in the address field lost the keyboard** to the page, and the typed text with it: WebView2
  takes the focus in its own time. A press in our own window now closes the menu without that; the page
  has the keyboard back after 200 ms only if nothing took it.
- **Esc over a full-screen video left full screen**: the page got the key's release. The menu is gone
  when Esc goes down, and closes when it is let go.
- **Alt+F4 did nothing** with a menu open. Alt now ends the menu, as it ends Windows' own.
- The menu closes when another tab comes up. A swapped submenu starts at its top.

## Checked in the running app
With real input (`SendInput`) in a test world:
- A press on the page, on the sidebar, in another program, and a wheel turn close it. A right click
  elsewhere moves it. Afterwards the page has the keyboard.
- Typing right after a click in the address field, tabs on top and on the left: 8 of 8.
- Copy on selected words. Save link as by mouse and by keys, and cancelled in the picker.
- Ctrl+Tab, Ctrl+T, Ctrl+W. Alt+F4, the X button and a system close with a menu open: the app ends.
- A full-screen `<video>`: the menu is on top, and Esc closes it and stays in full screen.

With posted messages: a page, a link, an image, a text field and a video, dark; the page's menu also
light (a build whose menu alone was told "light") and with tabs on top; a 520 pt wide window; submenus at
both edges.

## Still open
- Typed within a millisecond or so of the click, the first letter does not reach the address field. The
  same without a menu.
- After a system close, WebView2's own processes sometimes take from 7 to about 30 s to end. The same
  without a menu.
- A menu taller than the window scrolls; no menu met here was that tall.
- The Save picker on this PC was another program that stands in for Windows' own.

## Numbers
- `ci-local.ps1`: 3,296 passed, 0 failed, 32 ignored. The live WebView2 suite's number is on PR #165.
- From the right click to the menu's window, release build: 94 ms the first time, then 19 to 21 ms
  (debug: about 270 ms). Measured before the review's changes.
