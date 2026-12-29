# 2026-12-29: a tab dragged from one window to another (#29)

With Settings > Several windows on, a tab can be dragged out of its window on the Mac. Let go on another Emblem window, it moves there: onto a row, it takes that row's place, and anywhere else in the window it goes after the others. Let go outside every Emblem window, it gets a window of its own where it was dropped. The page never loads again. With the setting off (the default) nothing is different.

## What landed
- **`apps/emblem/src/ui/tab_drag.rs`.** macOS sends every move of a drag, and its release, to the window it began in, so the window under the pointer hears nothing. The first window finds out which Emblem window is under the pointer and hands it the move as one of its own. That window's rows then show where the tab would go, and take it, with the code they already had.
- **What a release does** is one pure function (`verdict`). The picture that follows the pointer says it before the button goes up: "Move to this window", "Move to a new window", or why not.
- **The picture outside a window** is a small panel above every window that lets the mouse through. GPUI can only draw inside its own windows.
- **`tab.moveToWindow {tab?, window?, to?, pair?}`.** `to` is the place among the tabs there; `pair` takes the other page of a split pair along, with its share and direction.
- **The only tab of a window** may join another window now, and the window it leaves closes. If that window has tabs in another Space, it stays with a blank tab. Before, the command refused.
- **`emblem-sys-mac`:** which window is under the pointer (`window::under_pointer`), a new window put at a point of whichever screen that is (`window::Placed`), a panel over everything (`Overlay::show_over_all`).

## `[decided-by-agent]`
- A tab dropped on another window's page joins that window too. Chrome makes a third window there; joining is the easier guess to undo.
- A tab let go up to 32 points outside its window stays: a row that slips past the sidebar's edge was on its way to another row.
- A tab from another window only takes a place in the list. It does not become half of a split pair on the way, even on the middle of a row.
- Not onto a window that shows another Space: the page lives on its Space's store. The picture says so.
- The only tab of a window dropped on the desktop stays, and the picture says why.
- The new window is as large as the one the tab came from, with the pointer over its tabs, and all of it on the screen.

## Found while testing with real drags
- The first build moved the first tab and then stopped redrawing. The other window was told through the handle that holds its view, and the row that took the tab updated that view a second time, which GPUI answers with a panic. The guard kept the app alive and left it half stuck. It is told through the other kind of handle now, and a test holds it.
- As a child window of the source, the picture went behind another Emblem window. It has no parent now.
- After a drag that ends outside its window, macOS brings that window to the front at the next press, whichever window is pressed, and it stays over the pressed one if that press starts a drag. Emblem 0.1.9 does the same after a row is dragged out and let go. With this feature it would happen all the time, so the pressed window is put back in front (`tab_drag::pressed`).

## Checked in the real app, with real drags in test worlds
Two and three windows, pictures looked at. A tab onto a row of the other window, onto its page, and onto the desktop: the window it gets is where it was dropped. The only tab of a window: refused on the desktop, with the reason on the picture; onto another window it moves and its window closes. A window in another Space: refused, with the reason. With split view on, the line above or below a row shows and is where the tab goes. A row let go 15 points past the edge stays. Rows still change places inside one window.

## Checked by breaking it
Fourteen rules, one at a time. The tests saw thirteen. The fourteenth, that a whole pair is asked for as a pair, has a check now, and it was broken again and seen.

## Still open
- Windows shows one window (`G-18`). What this asks of the system has stand-ins there.
- Esc does not end a drag. Letting go inside the window the tab came from does nothing, which is the way out.
- While the pointer is over the page of its own window, the tab's picture is behind the page, as it always was.
- Not tried on a second screen: this Mac has one. The place is worked out for whichever screen the tab is dropped on.
