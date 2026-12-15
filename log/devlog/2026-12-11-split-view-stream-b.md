# 2026-12-11: split view, Stream B: shared UI and the Mac (`split-b`, #28)

Plan: `docs/plans/2026-12-11-emblem-split-view-plan.md`, section "Stream B" (decisions 7, 8, 11 behaviour, 10 on the Mac). Base `275f256` (Task 0). Built and tested on the Mac only; the shared code is the same on Windows, which this machine cannot build.

## What landed
- **`ui/split_view.rs` (new, pure).**
  - `shown(strip, split_on) -> Option<Shown { pair, focused: Side }>`: the pair the selected tab is a page of, only with the flag.
  - `panes(bounds, permille, focused) -> Panes { left, right, divider, marker }`: the left pane is `permille`/1000 of the width left after the 8 pt gap, the right one the rest; a 2 pt band above each pane; the focused pane's band is the marker. Clamped to 200..=800, never negative or NaN.
  - `page_rect(pane, asking)`: an unfocused page that waits on a dialog gives its pane's top 28 pt to the strip "This page is asking something. Click to answer."
  - `placements(strip, split_on, bounds, live)`: what the reconcile places and where (the focused page first). With no pair: the selected page over the whole slot, exactly as before.
  - `contents(strip, shown)`: `Page`, `NewTab` (focused pane only) or `Empty` (an unfocused blank pane: "Empty page. Click to type an address.").
  - `click_command(strip, split_on, surface)`: the partner's surface gives `split.focus {side}`, the focused one nothing.
  - `Divider`: the drag state machine (live permille, one `split.resize` on release, a move with the button up ends it, double-click gives 500). `drag_permille` maps the pointer's travel to thousandths of the shared width.
  - `anchor_rect`: the focused pane (for the offer list and the save prompt).
  - `Row`, `rows`, `pair_click_target` (newer `last_used`, left on a tie), `drop_to`/`drop_command` (one `tab.move`), `pair_label` ("Left | Right").
- **`page_slot`.** One reconcile (`reconcile`, generic over a `Placing` trait so a fake tests it): prune, place each wanted page in its pane, hide every other placed page, and give a keyboard lost from a hidden page to the focused page (GPUI for a blank one). A keyboard on the partner is left alone: a click there made it first responder, and its `split.focus` follows. While a pair is on screen the slot draws, by flex (the left pane grows by `permille`, the right by the rest, from a 0 basis, so it matches `panes` of the slot's bounds): the marker bands, the divider (col-resize cursor, a grip, press/drag/release, double-click), the asking strip and the empty pane. The internal page and the `NewTabSlot` are children of the focused pane only. With no pair the slot's tree is what it was.
- **`layout`.** `Input.split` fills `Plan.pages` (`first` = left pane, `second` = right pane) through `split_view::panes`. Nothing else in the plan changes.
- **`window`.** `planned()` passes the pair's permille (or the live drag's). The window keeps the divider's state (`DividerHold`). `page_clicked` sends `split.focus {side}` for a click in the partner's page. The toolbar and the field are the focused page's by construction (it is the selected tab).
- **Rows.** With the flag on, a pair is one row in the sidebar list (`sidebar::split`, `selected_index`, `scroll_step` count it once), the peek's panel (same `parts`), the Space-motion layer (`other_layer`) and the top strip (`tab_row::pair_tab`). A click selects the newer `last_used` page; × or a middle click closes both (`split.closeBoth` for the pair on screen, else `tab.close` of each); dragging the row is one `tab.move` of its left page; a tab dropped on a pair row lands beside it. Flag off: two plain rows.
- **Anchors.** `offer_list::Frame::anchor(state, bounds)` is the focused pane's frame in a split; the offer list and the save prompt both use it. The new-tab page lays itself out for the focused pane's width (`newtab::focused_width`).
- **Mac host (decision 10).** No change to `HostView`. One new case in `crates/emblem-sys-mac/tests/window.rs`.

## Numbers
- `cargo fmt --all --check`: ok. `cargo clippy --workspace --all-targets --locked -- -D warnings`: ok.
- `cargo test -p emblem`: **959 passed, 0 failed, 6 ignored**. 20 new unit tests (below).
- `emblem-sys-mac` `tests/window.rs --include-ignored` (by hand, real window): **63 checks passed, 0 failed, 0 skipped**, the three new split checks among them. It ran clean on this (busy) machine this time.
- New tests (all pure or fakes; they run in both CI jobs):
  - `split_view` 12: the pair on screen; panes + gap + bands fill the page area for `Chrome::Mac` and `Chrome::Windows` (Left and Top) and equal `Plan.pages`; clamping and no negative/NaN; drag → permille, live moves, one command on release, double-click 500; both pages placed in their panes and the flag off placing one; the asking strip; the new-tab page only in the focused pane; click → `split.focus`; the anchor; rows; pair click target and drop; one `tab.move` per drop.
  - `page_slot` 4 (with `FakePages` as a `Placing`): both placed and the rest hidden; the partner never hidden while the pair is on screen; flag off places only the selected page over the whole slot; a keyboard lost from a hidden page goes to the focused one (GPUI for a blank one), and one on the partner stays.
  - `sidebar` 1 (one row for a pair, selected row counted once, flag off two rows, the row's drag one `tab.move`), `offer_list` 1 and `save_prompt` 1 (anchored on the focused pane), `newtab` 1 (laid out for the focused pane's width).
  - `layout`: the Task 0 test now checks that a split fills `Plan.pages` with the two panes and changes nothing else.
  - sys-mac real window, 3 checks: two visible containers side by side; a click in each reports its own surface and one in the gap none; hiding one leaves the other placed, at its frame and clickable.

## Deviations `[decided-by-agent]`
- **The pair is read from `Strip.splits` directly** (`split_view::shown`), not from `Strip::on_screen`/`pair_of`, which are stubs on this branch. The plan allows it. It is right as long as Stream A keeps `Strip.splits` to pairs that hold (`settle_on_screen`), which is its decision 3. After the merge `shown` could call `pair_of`; the answer must be the same.
- **The plan's test names, mapped:** "`sidebar::split` and `other_layer` give one row" is tested through `sidebar::split(strip, true)`, which `other_layer` calls for the parked strip (an element cannot be built in a unit test). "The reconcile with `FakePages`" uses a new `Placing` trait over the old `Pages`.
- **Signatures changed** (all callers are in Stream B's files, plus one line in `ui/peek_panel.rs` and the module line in `ui/mod.rs`, which are not on the Owns list but had to follow): `sidebar::split(strip, split_on)`, `selected_index(strip, split_on)`, `scroll_step(last, strip, split_on)`, `Split.list: Vec<split_view::Row>`; `page_slot(.., split: SplitSlot)` (one more argument, the split's state and colours).
- **The divider's live drag** is kept in a `DividerHold` (an `Rc<RefCell<Divider>>` and the slot's measured width) that the window owns and the slot's elements share, instead of `WindowView` methods like the sidebar edge's: the divider is drawn inside the slot, which has no view handle. While it is held, a transparent layer over the slot takes the moves and the release (the press began on GPUI's view, so AppKit sends it the drag over a page too). A redraw is asked with `window.refresh()`.
- **The offer list and the save prompt anchor on the pair's permille, not a live drag's** (their anchors have no handle on the divider). An offer during a divider drag is placed for the split before the drag until the release.
- **The asking strip** is shown when the partner tab's `dialogs` queue is not empty. Its ground is the hairline colour at 25 %; the words are the dim ink.
- **The divider's look:** the 8 pt gap shows the card's ground with a 2 × 32 pt grip of the hairline colour in its middle. The marker is `theme.accent`.
- **A pair row's ×** closes both pages (the plan says nothing): `split.closeBoth` when the pair is the one on screen (that command acts only on it), else `tab.close` of the right page then the left.
- **`tab()`'s tile** was factored out into `tab_row::tile` so a pair row draws its two the same way; three source-reading tests of `tab_row.rs` and one of `sidebar.rs` were pointed at the new function (`fn tile(`, `fn list_row(`), and the drag-count check allows the pair row's `.on_drag` (it builds its view from a clone, like the tab's).
- **A switch of the focused pane gives the new-tab page a fresh view** (its keyed state is under the pane's element id). Its typed text does not survive a move from one pane to the other; nothing else is lost.

## What this branch assumes of Stream A (check at the merge)
- `Strip.splits` holds only pairs that hold (`left` right before `right`, neither pinned, …); the selected tab in a pair with the flag on means that pair is on screen.
- `split.focus {"side": "left" | "right"}` selects that page with no effect; `browser_changed` then hands it the keyboard (`focus_is_orphaned` → `focus_page`).
- `split.resize {"permille": n}` sets the pair on screen's share; `split.closeBoth {}` closes the pair on screen.
- **`tab.move {id: left page, to}` moves the pair as a unit.** The row sends `to` as it would for one tab: the target row's last position when the dragged row comes from above it, its first when from below (`split_view::drop_to`). For a pair moved down, Stream A's unit move must read `to` the same way (where the left page ends up as if the pair were one tab), or the pair lands one place off. Worth one engine test after the merge.
- `PAIR_EVEN`, `PAIR_MIN`, `PAIR_MAX`, `clamp_permille`, `TabPair::new` from `emblem_domain::tabs::split` keep their names.
- A partner tab has a `surface` and a view while it is on screen (`Active`), so `placements` places it; a blank partner has none and gets the empty pane.

## For the real-app drive (after the merge)
- **The divider drag over a page:** the press is on GPUI's view, so AppKit should send it the drag; check the panes follow live and that the release over a page still ends it (one `split.resize`, probe the permille). Double-click → 500.
- **Keyboard after Focus Left/Right by menu:** the keyboard should move to the newly focused page (through `browser_changed`); after a click in the partner it must stay in the clicked text field (no blur/refocus of the page's field).
- **The new-tab page in the right pane** after Split Current Page: it is drawn in the focused pane only, at the pane's width; the left page stays live; the marker is over the right pane.
- **The asking strip:** an `alert()` in the unfocused page; the strip shows on that pane's top, the page under it; a click focuses that page and the banner shows the dialog.
- **Rows:** the pair row in the sidebar, the peek and the top strip; click selects the newer page; drag the row; × closes both.
- **Corners:** each pane's bottom corners are rounded by `HostView` (the left pane's bottom-right and the right one's bottom-left too).

## Gates
- `cargo fmt --all --check`: ok.
- `cargo clippy --workspace --all-targets --locked -- -D warnings`: ok.
- `cargo xtask verify`: layers, never-abort, purity, unsafe ok; **`parity ok (257 OS branches in 32 files, 40 registry entries)`** (unchanged from Task 0); **`commands-complete ok (135 commands)`**; its tests step FAILED on one timing test, below.
- `cargo test --workspace --locked --no-fail-fast`: **3,217 passed, 1 failed, 153 ignored**, 59 suites (Task 0: 3,198 passed).
  - The one failure is `emblem-domain` `tests/reader.rs` `the_hostile_shapes_are_read_in_linear_time_with_no_clock_but_one`, a wall-clock test (under 4 s per shape in a debug build). This branch changes nothing in `emblem-domain`. It failed alone too in debug with the machine at load about 7, and **passed alone in release (1.3 s)**. It is a timing test like `rank_perf`, not a regression; worth a rerun on a quiet machine.
- No `cfg` was added to any shared file.

## Still open
- Windows was not built here: the shared code has no new `cfg`, and `page_slot`'s placing closure is generic over each OS's view type (`HostView::place` with `HWND` there). Stream C's `host_view.rs` changes are needed for clicks and full screen in a split on Windows.
- The real-app drive (plan, Verification 2) and the Windows checklist (Verification 3).
