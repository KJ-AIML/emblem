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

## Checked in the running app
In a test world, with messages posted to the windows (not a real mouse):
- The page, a link, an image, a text field and a video, dark. The page's menu with a submenu also light
  and with tabs on top. An image and a field in a 520 pt wide window. Submenus to the right, and to the
  left at the right and bottom edges.
- Down, Enter on a link opens it in a background tab. Select all and Paste (by its letter) act on the
  field. Esc closes. The wheel inside the menu leaves it open.
- The light look came from a build whose menu alone was told "light"; Windows itself stayed dark.

## Still open
- By hand, with a real mouse: a press or a wheel turn outside closes the menu, a right click elsewhere
  moves it, another window taking the focus closes it. Copy on selected words.
- Picking a Save item in the new menu (it opens Windows' own Save As picker).
- A menu taller than the window scrolls; no menu met here was that tall.

## Numbers
- `ci-local.ps1`: 3,287 passed, 0 failed, 31 ignored.
- Live WebView2 suite: 28 tests, 298 checks, 0 failed; the new one is
  `the_app_draws_the_page_menu_and_answers_it` (12 checks).
- From the right click to the menu's window, release build: 94 ms the first time, then 19 to 21 ms
  (debug: about 270 ms).
