# Emblem P3c (Sidebar window) Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the sidebar the face of Emblem, as in Zen, Arc, Dia and Search: tabs, address field and navigation down the left, the page a rounded card on a ground-coloured frame, the sidebar folded with ⌘S. The top strip stays as a setting.

**Architecture:** No new crate, no new layer. A pure `layout` module decides where the sidebar, the card and the traffic-light room go (testable, bounds never negative). The window draws it with GPUI; the page's native container gets rounded corners in `emblem-sys-mac`. Fold is one UI-only command on the one registry; its state is session-only.

**Tech Stack:** GPUI (pinned rev; `TitlebarOptions { appears_transparent, traffic_light_position }`, `WindowControlArea::Drag`), objc2 in `emblem-sys-mac` (CALayer corner radius, traffic-light buttons).

**Spec:** `docs/decisions/ADR-001-emblem-design.md` §3 F1 ("tabs across the top or down the left … the sidebar folded with `⌘S`"), §4 R1, R5, R6, R8. Look and behaviour reference (read as spec, never depend): `repos/Search/Sources/Search/Fold.swift`, `Design.swift` (`Palette.frame`, `side*` greys, `Metrics.cardRadius` = 10), `TabBar.swift`, `Prefs.swift` (`sidebar`, `cards`, `sideHides`).

**Why a phase of its own.** The owner's stated taste (2026-11-15): tabs in a sidebar, not a Chrome strip. Every UI task after this (P4 password offers, P5 spaces) is placed in this window, so it goes first. ADR-001 already allows both positions, so no ADR changes; the default flips.

## Global Constraints

Everything in the P0–P3 plans' Global Constraints holds. In particular:

- **Performance first (R1).** Measured on the same machine against `main @ aa77706` with `cargo xtask bench daily`: idle CPU ≤ 0.5 % (today 0.075–0.094 %), own footprint no more than +2 MB over the same run mode (today 75.7 or 91 MB: the bimodal third drawable is known and not this plan's to fix), cold start no more than +20 ms (today ~350 ms), bundle ≤ 20 MB (today 15.4). A task that breaks one of these does not merge; it takes the named fallback.
- **R5.** Nothing in the layout can hand AppKit a negative, NaN or zero-sized frame. Every new FFI call is under `trampoline::guard`; new `unsafe` only in `emblem-sys-mac`, each with a `// SAFETY:` line.
- **R6.** The "keep folded until the pointer meets the edge" behaviour is a blueprint flag (`sidebar_hides`) defaulting to `false`, with a Settings switch (switches are generated from the schema). Left being the default position is the one default this plan changes; it is not an add-on, it is the window.
- **Existing settings files.** A file with `"tabs_position": "top"` stays on top; a file without the key gets the new default (`Left`). A file from a newer build keeps its tolerant reading.
- **Window sizes.** The window minimum stays as it is. At any width the page card keeps at least `MIN_CARD_W` = 320 pt; the sidebar gives way first (clamped to `SIDEBAR_MIN` = 180), then folds itself for that frame.
- **Constants (decided here, `[decided-by-agent]`, change freely with a note):** `SIDEBAR_W` = 240, `SIDEBAR_MIN` = 180, `SIDEBAR_MAX` = 420, `CARD_RADIUS` = 10, `CARD_GAP` = 6 (frame visible around the card on the top, right and bottom; the sidebar side has none), `TRAFFIC_ROW_H` = 38, `TRAFFIC_ROOM_W` = 78, `PEEK_EDGE` = 4, `PEEK_DWELL_MS` = 150, `PEEK_GRACE_MS` = 400.
- **No new third-party crate.** No network. Tests use `--world NAME`; never the real profile or `dev`. Window screenshots only with `screencapture -l <windowid>` of Emblem's own window.

## Review Focus

1. **⌘L, ⌘T, or a link opening a tab while the sidebar is folded.** The field lives in the sidebar. Expected: the sidebar comes out (fold off, or a peek) and the field has the keyboard; nothing is typed into the page. (Task 3.)
2. **A narrow window, or a window dragged narrower while the sidebar is open.** Expected: the card never drops under `MIN_CARD_W`; the sidebar shrinks, then folds for that frame; no frame handed to AppKit is empty or negative. (Task 1 `layout` tests.)
3. **Full screen and leaving it.** No traffic lights exist, so no `TRAFFIC_ROW_H` room is reserved and the card goes edge to edge (Search idea 184 / #607); coming back restores the room, with the sidebar folded or not. (Task 1, Task 3.)
4. **A dark/light switch while the app runs.** Layer colours (the card's edge) do not follow the appearance on their own. Expected: the card's edge matches the new appearance on the next frame. (Task 1.)
5. **500 tabs.** Expected: the selected tab is scrolled into view on ⌘1–⌘9 / ⌃Tab / a new tab; idle CPU stays at the budget; the list does not rebuild on a frame where nothing changed. (Task 2.)

---

## File structure

| File | Responsibility |
|---|---|
| `apps/emblem/src/ui/layout.rs` (new) | Pure: `plan(input) -> Plan`; no GPUI types beyond plain `f32` rects. All size rules live here. |
| `apps/emblem/src/ui/sidebar.rs` (new) | The sidebar view: traffic row + nav buttons, the field, pins, the tab list, the new-tab row. Moves the Left-mode half of `tab_row.rs` and the toolbar out of `window.rs`. |
| `apps/emblem/src/ui/tab_row.rs` | Keeps the top strip; shares `tab`/`letter_tile` with the sidebar. |
| `apps/emblem/src/ui/window.rs` | Titlebar options, `render` chooses between the two windows via `layout::plan`; fold + peek state. |
| `apps/emblem/src/ui/theme.rs` | New pairs: `FRAME`, `SIDE_SELECTED`, `SIDE_HOVER`, `SIDE_TILE`, `CARD_EDGE`. |
| `crates/emblem-sys-mac/src/host_view.rs` | `HostView::set_corner_radius(f64)` (applies to every container, and to containers placed later). |
| `crates/emblem-sys-mac/src/window.rs` | `set_traffic_lights_hidden(&Window, bool)`, `is_full_screen(&Window)`. |
| `crates/emblem-blueprint/src/{settings,keymap}.rs` | `tabs_position` default `Left`; `sidebar_width`; flag `sidebar_hides`; key `cmd-s` → `window.toggleSidebar`. |
| `crates/emblem-engine/src/cmds/window.rs` | `window.toggleSidebar` (UI only), `window.setSidebarWidth` (UI only). |
| `crates/emblem-domain` (state) | `BrowserState.sidebar_folded: bool`, `Event::SidebarFolded(bool)` (session-only, never persisted). |

---

### Task 1: The card, the frame, the transparent titlebar

**Files:** create `apps/emblem/src/ui/layout.rs`; modify `ui/window.rs`, `ui/theme.rs`, `ui/mod.rs`, `emblem-sys-mac/src/{host_view,window}.rs`; tests in `layout.rs`, `host_view.rs`, `crates/emblem-sys-mac/tests/` (a window test for the radius, WindowServer, `#[ignore]` with the others).

**Interfaces:**
- Produces:
  ```rust
  pub struct Input { pub window: (f32, f32), pub left: bool, pub folded: bool, pub full_screen: bool, pub sidebar_w: f32 }
  pub struct Rect { pub x: f32, pub y: f32, pub w: f32, pub h: f32 }
  pub struct Plan { pub sidebar: Option<Rect>, pub card: Rect, pub traffic_room: Option<Rect>, pub radius: f32 }
  pub fn plan(i: Input) -> Plan;
  ```
  `HostView::set_corner_radius(&mut self, radius: f64)`; `emblem_sys_mac::set_traffic_lights_hidden(window: &gpui::Window, hidden: bool) -> Result<(), SysError>`; `emblem_sys_mac::is_full_screen(window: &gpui::Window) -> bool`.

- [ ] **Step 1: Write the failing tests for `plan`.** Names and assertions: `open_left_window` (1200×800, `left`, not folded → `sidebar = (0,0,240,800)`, card `x = 240`, `y = 6`, right and bottom gaps 6, `radius = 10`); `folded_card_fills` (folded, left, 1200×800 → `sidebar = None`, card `(6, 6, 1188, 788)`, `traffic_room = None` because the buttons are hidden while folded); `top_mode_has_no_sidebar_and_no_radius`; `narrow_window_shrinks_sidebar_first` (width 520 → sidebar 200, card ≥ 320); `very_narrow_folds_for_the_frame` (width 480 → `sidebar = None`, card ≥ 320, no error); `full_screen_goes_edge_to_edge` (card = whole window, `radius = 0`, `traffic_room = None`); `never_negative_or_nan` (property loop over widths 0..2000 step 7 and heights 0..1200 step 11, plus `f32::NAN`, `f32::INFINITY`, negative: every rect finite, `w >= 0`, `h >= 0`; an input that cannot hold a card yields a 1×1 card, never zero).
- [ ] **Step 2: Run them** (`cargo test -p emblem --lib layout`). Expected: FAIL, `plan` not defined.
- [ ] **Step 3: Implement `plan`** in `ui/layout.rs`. Pure arithmetic; clamp every input first (`f32::is_finite`, minimum 1.0).
- [ ] **Step 4: Run the tests.** Expected: PASS. One mutation (drop the `MIN_CARD_W` clamp) kills `narrow_window_shrinks_sidebar_first`.
- [ ] **Step 5: Colours.** Add the five pairs to `theme.rs`, light/dark, from Search's `Palette.NS` (`frame` 0.955/0.075, `sideWash` 0.895/0.155, `sideHover` 0.915/0.13, `sideTile` 0.925/0.115 as 0–1 greys, converted to `0xRRGGBBAA`), and a test that every pair differs between light and dark and that `FRAME != PAGE`.
- [ ] **Step 6: Titlebar.** In `window::open`, `TitlebarOptions { title: Some("Emblem"), appears_transparent: true, traffic_light_position: Some(point(px(14.), px(13.))) }`. The strip across the top mode reserves `TRAFFIC_ROOM_W` at its left and carries `WindowControlArea::Drag` on its empty parts, so the window still moves by the strip and, in left mode, by the sidebar's traffic row.
- [ ] **Step 7: Render from the plan.** `render` calls `layout::plan` with the window's size, `tabs_position`, fold, `is_full_screen`; paints the frame colour behind everything; the card is a `div` with `.rounded(px(radius)).overflow_hidden()` holding the page slot (so GPUI-drawn internal pages clip to it too). In top mode nothing changes except the traffic-light room.
- [ ] **Step 8: Round the native page.** `HostView::set_corner_radius`: `container.setWantsLayer(true)`, `layer.cornerRadius = r`, `layer.cornerCurve = continuous` (`kCACornerCurveContinuous`), `layer.masksToBounds = true`; stored so containers placed later get it; called from `place_pages` whenever `plan().radius` changes. Test (WindowServer, `#[ignore]`): after `place`, `container.layer().cornerRadius() == 10.0`; after `set_corner_radius(0.0)` it is 0.
- [ ] **Step 9: Measure (the gate).** Build the bundle and run `cargo xtask bench daily` three times and `cargo xtask bench demo-local` once; compare with the three numbers in Global Constraints. Take one `screencapture -l` of Emblem's window in light and in dark and look at both. **Fallback, decided in advance:** if idle CPU or footprint breaks its limit with masking on, use `radius = 0` for the native page (a square page inside the frame, the gap kept) and keep `CARD_RADIUS` for GPUI-drawn pages; record the numbers in the devlog and open "rounded native page" in Still open. Do not pick the fallback without the numbers.
- [ ] **Step 10: Commit** (`feat(P3c): the card, the frame and the transparent titlebar`).

### Task 2: The sidebar, and Left as the default

**Files:** create `apps/emblem/src/ui/sidebar.rs`; modify `ui/{window,tab_row,mod}.rs`, `crates/emblem-blueprint/src/settings.rs`; tests in those files.

**Interfaces:**
- Consumes: Task 1 `layout::plan`, theme pairs.
- Produces: `pub fn sidebar(state: &BrowserState, theme: Theme, field: AnyElement, nav: [AnyElement; 3], rows: Vec<AnyElement>, pins: Vec<AnyElement>, new_tab: AnyElement, width: f32) -> AnyElement`; `Settings::default().tabs_position == TabsPosition::Left`.

- [ ] **Step 1: Failing settings tests.** In `settings.rs`: `default_tabs_position_is_left`; `stored_top_stays_top` (`{"tabs_position":"top"}` → `Top`); `missing_key_is_left`; update the existing tests that pin `Top` (lines 314, 377, 393 name them: an unknown value now falls back to `Left`). Run: FAIL.
- [ ] **Step 2: Flip the default** in `Default for Settings` and the doc comment on the field. Run: PASS. Mutation: restore `Top`; `default_tabs_position_is_left` fails.
- [ ] **Step 3: Failing view tests** (the pure parts): in `sidebar.rs`, `rows_split_pins_from_tabs` (pinned tabs come out as tiles in rows of 4, unpinned as list rows, order kept, a private tab keeps its mark); `selected_row_index` (a function `selected_index(&Strip) -> Option<usize>` over the list rows only, `None` for a pin or an empty strip).
- [ ] **Step 4: Build the sidebar.** Top to bottom: the traffic row (`TRAFFIC_ROW_H` high, `TRAFFIC_ROOM_W` empty on the left with `WindowControlArea::Drag`, then ‹ › ↻ pushed right); the address field at full width (the same `Entity` the toolbar used, unchanged behaviour: focus, ⌘L, suggestions); the pin tiles; the tab list (scrolls, selected row in `SIDE_SELECTED`, hover in `SIDE_HOVER`); a "New tab" row at the end of the list (the `+`, now a full-width row with a label) pinned to the bottom of the sidebar, not of the list. Loading progress is the field's border colour as today. Top mode keeps the old toolbar under the strip.
- [ ] **Step 5: Window.** In left mode the right column holds only the notice, the bookmarks bar, the blocked-popups bar, the dialog banner, the find bar and the card. The suggestions overlay anchors to the field's new position (`want_overlay` already takes the field's bounds) and is at least 420 pt wide, left-aligned to the field.
- [ ] **Step 6: Scroll into view.** When the selected tab changes (or a tab is added), scroll the list so it is visible: use GPUI's `ScrollHandle::scroll_to_item` on the list container. Test with a `TestAppContext`-style render only if the existing UI tests do that; otherwise pin `selected_index` and run the 500-tab case in the bench (Step 8).
- [ ] **Step 7: Settings page text.** "Tab strip position" stays a choice (Top / Left); the description says the left is the default.
- [ ] **Step 8: Run and measure.** `cargo test -p emblem -p emblem-blueprint`; a 500-tab world (`--world t3c500`), seeded through the world's session file by a test helper (the review fix NET-2 caps the live tabs a script can open, so `tab.new` × 500 over the socket is refused past that cap; restored tabs are sleeping records, which is also the realistic case), and the `cargo xtask bench` idle check with it open; clean the world by exact path. Limits as in Global Constraints.
- [ ] **Step 9: Commit** (`feat(P3c): the sidebar and Left as the default`).

### Task 3: Fold with ⌘S

**Files:** modify `crates/emblem-domain` (state, event), `crates/emblem-engine/src/cmds/window.rs`, `crates/emblem-blueprint/src/{keymap,settings}.rs`, `ui/window.rs`, `emblem-sys-mac/src/window.rs`; tests in each.

**Interfaces:**
- Produces: command `window.toggleSidebar {}` (UI only, `Kind::Action`, `Access::Open`, `Output = bool`, the new `folded`); `BrowserState.sidebar_folded: bool`; `Event::SidebarFolded(bool)`; flag `sidebar_hides` (default `false`).

- [ ] **Step 1: Failing tests.** Domain: `sidebar_folded_is_session_only` (`SidebarFolded` produces no `Persisted` record, R4 test style of the other UI events; a restored session starts unfolded unless `sidebar_hides`). Engine: `toggle_sidebar_flips` (twice returns to the start), `toggle_sidebar_is_ui_only` (the script surface refuses it: `commands-complete` shows it). Keymap: `cmd_s_is_toggle_sidebar` (and the existing conflict test still passes). Blueprint: `sidebar_hides_defaults_false`.
- [ ] **Step 2: Implement** the event, the state field (default `false`), the command, the key, the flag. `cargo xtask verify` must stay green (`commands-complete` needs the command's examples).
- [ ] **Step 3: Window.** `layout::plan` already takes `folded`; `render` passes `state.sidebar_folded`. At launch, `sidebar_folded = settings.flags.sidebar_hides`.
- [ ] **Step 4: Traffic lights.** When folded (and not full screen) hide the three buttons (`set_traffic_lights_hidden(true)`) so they never sit on the page; show them again when unfolded or while the sidebar is peeking (Task 4). Test (WindowServer, `#[ignore]`): `standardWindowButton` is hidden after folding and visible after unfolding.
- [ ] **Step 5: Review Focus 1 and 3.** ⌘L, ⌘T and `tab.new` unfold when folded (an engine rule: `Event::SidebarFolded(false)` is emitted by the commands that focus the field; the UI maps `Effect::FocusField` to it) and the field takes the keyboard. Tests: `focus_field_unfolds_the_sidebar`; `full_screen_toggle_keeps_fold_state` (a unit test on the view's state machine, not a screenshot).
- [ ] **Step 6: Mutation and measure.** Remove the unfold in the ⌘L path: `focus_field_unfolds_the_sidebar` fails. `cargo xtask bench daily`: idle CPU unchanged.
- [ ] **Step 7: Commit** (`feat(P3c): fold the sidebar with ⌘S`).

### Task 4: Peek at the edge (attempt; has a fallback)

**Files:** modify `ui/window.rs`, `emblem-sys-mac/src/overlay.rs` only if the existing `Overlay::open` cannot host a sidebar; create `ui/peek.rs` (state machine).

**Interfaces:**
- Produces: `ui::peek::Peek` with `fn on_pointer(&mut self, x: f32, inside_window: bool, from_inside: bool, now_ms: u64) -> PeekAction` where `PeekAction` is `None | Show | Hide`; times from `PEEK_EDGE`, `PEEK_DWELL_MS`, `PEEK_GRACE_MS`.

The page is a native view above GPUI paint, so a sidebar GPUI draws cannot cover it. The peek therefore has to be a child window (as the suggestions overlay is). That is why this task has a fallback.

- [ ] **Step 1: Failing state-machine tests** (`peek.rs`, a fake clock): `rest_at_the_edge_shows_after_dwell`; `crossing_to_another_display_does_not_show` (the pointer came from outside the window); `leaving_hides_after_grace`; `returning_within_grace_keeps_it`; `field_focus_keeps_it_open` (while the field has focus the machine never says `Hide`).
- [ ] **Step 2: Implement `Peek`.** Run: PASS; mutation (grace 0) kills `returning_within_grace_keeps_it`.
- [ ] **Step 3: The overlay.** Open the sidebar content in an `Overlay` child window of `SIDEBAR_W × window height`, over the card's left edge; it shows the same `sidebar` view; an internal-state `peeking: bool` drives the traffic lights (shown while peeking).
- [ ] **Step 4: Measure** footprint with the overlay created lazily (not at launch) and destroyed on hide: own footprint with the sidebar folded and not peeking must equal Task 3's. If the overlay's drawable cannot be released, or the footprint rule breaks, use the **fallback**: no peek; a click on a 4 pt strip at the left edge, or ⌘S, unfolds. Record it and list "peek over the page" in Still open.
- [ ] **Step 5: Commit** (`feat(P3c): peek the sidebar at the edge`, or `feat(P3c): unfold from the left edge` with the fallback).

### Task 5: Resize, close-out

**Files:** modify `ui/window.rs`, `ui/sidebar.rs`, `crates/emblem-blueprint/src/settings.rs`, `crates/emblem-engine/src/cmds/window.rs`; the devlog `log/devlog/2026-11-15-p3c.md`.

**Interfaces:**
- Produces: `Settings.sidebar_width: u32` (default 240, clamped to `SIDEBAR_MIN..=SIDEBAR_MAX` on read, a bad value takes the default); command `window.setSidebarWidth { width: u32 }` (UI only; clamps; saved through `SettingsChanged`).

- [ ] **Step 1: Failing tests.** `sidebar_width_clamps_on_read` (50 → 180, 9999 → 420, a string → 240); `set_sidebar_width_clamps_and_saves`.
- [ ] **Step 2: Implement** the setting and the command; a 5 pt drag handle on the sidebar's right edge calls the command on mouse-up (live width during the drag is view state; one `SettingsChanged` per drag, not per mouse move). Double-click resets to 240.
- [ ] **Step 3: Close-out.** `cargo fmt`, clippy `-D warnings`, `cargo xtask verify`, `scripts/ci-local.sh`, the workspace tests once, `cargo xtask bundle` (size), `cargo xtask bench daily` and `demo-local`. Devlog: what landed, the numbers against the Global Constraints, every `[decided-by-agent]` constant, Still open (the owner's on-screen checks: drag the window by the sidebar's top row, the traffic lights on fold and unfold, full screen in and out, ⌘L while folded, the edge peek by hand, dark/light switch).
- [ ] **Step 4: Commit** (`chore: P3c close-out devlog`).

---

## Self-review

- **Spec coverage:** F1's "tabs down the left, sidebar folded with ⌘S" is Tasks 1–3. The owner's taste (Zen/Arc/Dia/Search) is the card, the frame, the field in the sidebar, the peek. `tabs_position` stays a setting, so the top strip is not lost.
- **Gaps named, not hidden:** the rounded native page and the peek each have a measured fallback. Spaces, split view and multiple windows stay in P5.
- **Type consistency:** `Plan`/`Input`/`Rect` (Task 1) are what Tasks 2–4 call; `sidebar_folded` and `Event::SidebarFolded` (Task 3) are what Task 4's `peeking` sits beside; `sidebar_width` (Task 5) feeds `Input::sidebar_w`.
- **Proportion:** five tasks, about half a P3 task each except Task 4.
