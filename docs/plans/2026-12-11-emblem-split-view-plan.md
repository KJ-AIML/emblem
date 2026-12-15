# Emblem: split view (#28), macOS and Windows: implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: superpowers:subagent-driven-development. Read `AGENTS.md`, `docs/emblem/parity-mac-windows.md` and this plan first.

**Goal:** two pages side by side in one window (Search's Split View: Split Current Page, Focus Left/Right/Other Page, Swap Pages, Separate Split Tabs, Close Both Pages, a divider), on macOS and Windows, saved with the space, behind the flag `split_view` (off by default, R6). With the flag off the app is exactly 0.1.3.

**Out of scope:** several windows (#29). This plan only keeps room for it (decision 12).

**Base:** `main` = `5f705f1` (release 0.1.3). Branch `feat/split-view`; Task 0 commits on it, and the streams branch from Task 0's commit.

**Starting point:** `docs/plans/2026-11-24-emblem-p5b-split-windows-plan.md` (main `d6b94d4`, Mac only): its split decisions 1–9, the split parts of Task 0, Streams A and B, and Review Focus 1–2. Decisions kept as they were are marked *kept*. Changed ones say what changed and why.

## What changed since the old plan (read from the code, 2026-12-11)

- **Commands: 129** (`crates/emblem-engine/tests/cmds.rs`: `assert_eq!(registry.len(), 129)`). The old plan expected 128 after P4. **Groups: 25** (`cmds/mod.rs` test `assert_eq!(all().len(), 25)`). **Flags: 11** (`Flags::all()`, `passwords` last). After this plan: 135 commands, 26 groups, 12 flags.
- An entity `window.*` already exists (`cmds/window.rs`, 6 commands: `toggleTabsPosition`, `toggleSidebar`, `setSidebarWidth`, `setNewTab`, `probe`, `resizeForTest`). It matters for #29 naming, not for this plan.
- File sizes (lines): `ui/window.rs` 3,839 (was 3,191), `app.rs` 3,191, `wiring.rs` 3,042, `menu.rs` 2,045, `ui/sidebar.rs` 1,516, `ui/tab_row.rs` 1,547, `ui/space_motion.rs` 1,216, `ui/win_menu.rs` 1,028, `ui/layout.rs` 939, `ui/toolbar.rs` 640, `ui/page_slot.rs` 367, `domain/state.rs` 3,546, `domain/session.rs` 1,690, `tabs/strip.rs` 888, `tabs/lifecycle.rs` 827, `tabs/mod.rs` 682, `blueprint/keymap.rs` 1,368, `blueprint/flags.rs` 626, `sys-mac/host_view.rs` 569, `sys-win/host_view.rs` 1,179, `engine/tests/cmds.rs` 9,997.
- **The Windows port is in.** One GPUI app with two page engines (`emblem-sys-win`, `emblem-web-wv2`), the shared App Menu (`ui/win_menu.rs`, drawn on both OSes: D-01, D-03), `Keymap::for_pc()` (D-06), `win_accel.rs` (WebView2 accelerators), `os_copy.rs` (PC wording, D-20), the `parity` gate and `docs/emblem/parity-sites.txt`.
- **Keymap facts:**
  - Mac (`Keymap::default()`): `cmd-alt-n`, `ctrl-left` and `ctrl-right` are not bound anywhere: no command binding, window key or system key. Emblem's field binds `ctrl-left/right` only under `#[cfg(windows)]` (`ui/field.rs:129-131`). macOS Mission Control takes ⌃←/⌃→ by default.
  - Windows (`for_pc`): `pc_accel` maps `cmd-alt-{b,c,i,j,l}` but has **no entry for `cmd-alt-n`**, so a `cmd-alt-n` binding would be **silently dropped** on Windows. `pc_accel` passes chords without `cmd` through unchanged, so `ctrl-left`/`ctrl-right` would become **app-wide Ctrl+←/→ bindings**. Those are word moves in Emblem's field (D-07) and in every web text field, and `win_accel::match_key` would take them from WebView2 (`vk_name` knows 0x25/0x27). `ctrl-alt-n` is free in the PC keymap and in `WINDOWS_EXTRAS` (F5, Ctrl+F5, Alt+←/→). `ctrl-alt-left/right` are `space.prev/next`.
- **Page hosting:** `page_slot::place_pages` places the selected surface, hides every other surface and prunes. Both `HostView`s already keep several pages, and the Mac's click hit-test (`clicked_page`) picks the visible page under the pointer. **Windows' click (`WM_PARENTNOTIFY`) reports the first visible page, not the one clicked.** And **Windows `place()` leaves element full screen whenever another surface is placed** (`host_view.rs` ~484). Both are wrong once two pages are visible.
- Lifecycle: `Life::Active` is documented as "at most one tab, the selected one" (`tabs/mod.rs:42`). `Event::TabLife`'s apply makes only `strip.selected` Active (`state.rs:529-538`). `Strip::select/leave/arrive` move only the selected tab. Crash auto-reload asks `strip.selected == Some(tab)` (`cmds/tab.rs` `on_crash`). `float_what_was_left` (`engine.rs:428`) floats the tab that lost the selection.
- Session: `SessionDoc { tabs, selected, current_space, spaces }`, format stamp unchanged since P5a. `from_json` is a hand-written, tolerant reader that drops bad tab entries, so saved indices shift.

## Decisions `[decided-by-agent]` (the owner said not to ask)

1. **Flag `split_view`, default off, Settings > Tabs (R6).** *Kept.* Label "Split view". Mac help: "Show two pages side by side: Tabs > Split Current Page (⌥⌘N). Both pages stay live while they are on screen, so a split costs one more page in memory." PC help (`os_copy::field_help`, D-20): "Show two pages side by side: Emblem menu > Split Current Page (Ctrl+Alt+N). Both pages stay live while they are on screen, so a split costs one more page in memory."
   - Flag off: no menu item, no key (the chords reach the page). Pairs are drawn as two plain tabs and kept in the state and the session. Nothing acts on them.

2. **The model: `Strip.splits: Vec<TabPair>`** in new `crates/emblem-domain/src/tabs/split.rs`: `TabPair { left: TabId, right: TabId, permille: u16 }`, clamped to `PAIR_MIN = 200 ..= PAIR_MAX = 800`.
   - Two pages, side by side only.
   - The focused page is `strip.selected`. The partner is the other one.
   - Per strip, so a pair parks with its space and is per window later (#29).
   - *Kept.* One correction: `Strip` has no serde, so there is no "serde default". Persistence is only through `SessionDoc`.

3. **When a pair holds** (`Strip::pairs_hold`): both tabs are in the strip, adjacent, left first; neither pinned; both private or both not; neither `Life::Internal` nor a reader tab; each tab in at most one pair. Anything that breaks this drops the pair in the same `apply`.
   - **Changed:** `tab.move` of a pair member moves the pair as one unit (the partner follows, order kept), instead of separating it. Reason: the sidebar's one pair row is dragged as one, and two `tab.move` calls would break the pair in between.
   - **Changed:** a tab inserted "after the selected tab" (`insert_after_selected`: ⌘T, a duplicate, a pop-up, a reader tab) goes after the pair, not between its pages. Reason: inserting between the pages would silently break the pair. Reading mode therefore no longer separates a pair: the reader opens as its own tab after it.
   - Still separates: closing one page, pinning one, a page turning into an internal page, `tab.moveToSpace` of one.

4. **Two pages on screen are two `Active` tabs (R1).** *Kept in substance, mechanism changed.*
   - `Life::Active` now means "on screen": the selected tab, plus its partner while `split_view` is on.
   - `BrowserState::on_screen(id) -> bool` and `Strip::on_screen(split_on) -> OnScreen { focused, partner }` are the only places that say it.
   - **Changed:** rather than threading the flag through `Strip::select/leave/arrive`, `BrowserState::apply` ends with `settle_on_screen()`. It drops pairs that no longer hold (current and parked strips), sets on-screen tabs that have a view to `Active` and every other tab with a view to `Background`. It runs only when some strip has a pair or the event is `SettingsChanged`/`Split*`, so with no pair it costs nothing. Reason: one rule, in one place, covers selection, close, move, space change and the flag turning off.
   - `Event::TabLife`'s apply asks `on_screen(id)`, not `selected`.
   - The engine wakes the partner where it wakes the selected tab (`select_and_wake`, `select_and_wake_in`, `wake`, session restore, `space.enter`, the flag turning on).
   - `on_crash` uses on-screen, so the visible partner gets its one R5 reload.
   - `float_what_was_left` doesn't float a tab that is still on screen.
   - The "refused `RestoreView` becomes a `CreateView`" rule applies to both pages.
   - **Cost: one more live web view while a pair is on screen, nothing else.** Leaving the pair makes both pages `Background`, so they sleep by the normal timer.

5. **Commands, entity `split`**, UI and SCRIPT, `available` only with the flag ("Turn on Split view in Settings > Tabs."). *Kept:* `split.open {tab?}`, `split.focus {side: left|right|other}`, `split.swap`, `split.separate`, `split.closeBoth`, `split.resize {permille}`.
   - Without a pair on screen: `Unavailable` "No split view on screen."
   - Pin, internal page or reader: `Unavailable` "This tab can't be split."
   - `split.open` without `tab` opens a blank tab of the same kind right of the selected tab (after any pair: decision 3), pairs it, selects it and asks `Effect::FocusField`. With a pair already on screen it focuses the right page.
   - 6 commands: 129 → **135**; groups 25 → **26**.
   - **New:** `window.probe` gains an optional `split { left, right, permille, focused }` (additive JSON) so the bench and the drive can read the pair.

6. **Keys.**
   - Mac, *kept*: `key_if("split.open","cmd-alt-n","split_view")`, `with_if("split.focus","ctrl-left",{"side":"left"},"split_view")`, `with_if("split.focus","ctrl-right",{"side":"right"},"split_view")`. Mission Control takes ⌃←/⌃→ by default, so the menu items are the usual way in (as with ⌃1–⌃9).
   - **Windows, new:** `pc_accel` gains `"cmd-alt-n" => "ctrl-alt-n"`, so Split Current Page is **Ctrl+Alt+N**. `for_pc` **drops** `split.focus`'s `ctrl-left`/`ctrl-right`: they are word moves in the field (D-07) and in web text fields, and `win_accel` would take them from WebView2. On Windows, Focus Left/Right Page have no key (App Menu only).
   - This is a platform difference: the D-06 text is updated. It's data in `for_pc`, not a `cfg`, so `parity-sites.txt` doesn't change.
   - Known limit, already true today: Ctrl+Alt+letter is AltGr on some layouts (Polish AltGr+N is ń), as with the existing `ctrl-alt-l` and `ctrl-alt-c`. Written in D-06, not worked around.

7. **Internal pages are never panes** (one GPUI instance each). *Kept.*
   - The new-tab page (one `NewTabSlot` per window) draws only in the **focused** pane. An unfocused blank pane shows the card's ground and one line, "Empty page. Click to type an address."
   - The reader part of the old rule is dropped (decision 3).

8. **Drawing.**
   - **Changed:** one reconcile, not two slots. `page_slot::place_pages` gets the page-area bounds. A pure `split_view::panes(bounds, permille, focused_side) -> Panes { left, right, divider, marker }` cuts them, and the reconcile places both surfaces, hides the rest and prunes. Reason: two canvases would each hide the other's page.
   - **Changed (native views cover anything GPUI draws over them, on both OSes):** the divider is an **8 pt gap** between the panes, drawn by GPUI (`col-resize` cursor; dragged live in the view; one `split.resize` on release; double-click sends 500). Each pane keeps its own rounded bottom corners, so `HostView` needs no new corner API. The focus marker is a 2 pt accent line in a 2 pt band **reserved above** each pane, not over it. The "This page is asking something. Click to answer." strip **takes 28 pt from the top of the unfocused pane**, not an overlay.
   - One toolbar and one field: they show the focused page. A click in the partner's page focuses it (`HostView::on_page_click` → `split.focus {side}`). A click in the focused page does nothing new.
   - Sidebar list, peek panel, Space-motion layers (`sidebar::other_layer`) and the top strip draw a pair as **one row**: both icons and "Left | Right", truncated. A click selects the page used last (newer `last_used`). Dragging the row sends one `tab.move` (decision 3).
   - **Changed:** ⌘1–9, next/previous tab and the ⌃Tab switcher still count **tabs**, not rows. Next Tab from the left page focuses the right page. Reason: no change to `Strip::tab_for_index` and friends, which every space and engine test relies on, and Emblem draws no tab numbers.
   - The sign-in offer list and the save prompt (`offer_list::anchor`, `save_prompt::anchor`) anchor on the **focused pane's** rect.

9. **Saved with the space.** *Kept, minus windows.* `SessionDoc.splits` and `SessionSpace.splits`: `Vec<SessionPair { left: usize, right: usize, permille: u16 }>`, indices into that strip's **saved** `tabs`.
   - Built after `capture` filters out private, bench and unkept tabs. A pair whose tab isn't saved is not written (R4).
   - `skip_serializing_if = "Vec::is_empty"`, so a document with no pair is byte-identical to today's.
   - `from_json` reads `splits` tolerantly and maps raw indices to kept ones. A pair that names a dropped, out-of-range, equal or non-adjacent entry is dropped.
   - Restore keeps only pairs that hold, then wakes both pages if the restored selection is in one (two views: "one per page on screen").
   - No `SessionWindow` (out of scope).

10. **Host views (new: Windows was not in the old plan).**
    - Mac (`emblem-sys-mac/src/host_view.rs`): **no code change.** `place` keeps one container per surface, `clicked_page` hit-tests visible containers, and `focus_page(surface)` is per surface. One new case in the real-window suite `tests/window.rs` (run by hand).
    - Windows (`emblem-sys-win/src/host_view.rs`):
      - (a) `WM_PARENTNOTIFY` for a button-down hit-tests the click point (low/high word of `lparam`, parent client pixels) against each visible page's `last_rect` (a pure `page_at(&[(SurfaceId, rect)], x, y)`). `GotFocus` → `notify_page_focus` stays the authoritative path.
      - (b) `place(surface)` no longer leaves element full screen because another surface was placed. `hide`, `remove` and `prune` of the full-screen surface still leave it, which covers a tab switch, since the reconcile hides the old page.
    - Web engines: no change. WebKit throttles per view; WebView2's `SetIsVisible` and memory target follow each container's `WM_SHOWWINDOW` (`web-wv2/view.rs` `apply_visibility_and_memory_level`), so both panes are `NORMAL`.

11. **Menus, both OSes.**
    - Mac menu bar, Tabs, after Search Tabs…, only with the flag: Split Current Page ⌥⌘N, Focus Left Page ⌃←, Focus Right Page ⌃→, Focus Other Page, Swap Pages, Separate Split Tabs, Close Both Pages, then a separator. *Kept.*
    - **New:** the App Menu (`win_menu::rows_for_chrome`, drawn on both OSes) gets the same rows after the current-tab rows, with the flag. Its hints come from each OS's keymap: "⌥⌘N" / "Ctrl+Alt+N"; Focus Left/Right show "⌃←"/"⌃→" on the Mac and no hint on Windows.
    - `MenuModel.split_on`, and **`MenuModel::key_flags` gains `split_view`**, so `app.rs`'s existing rebind on `key_flags` change binds and unbinds the keys. No new code in `app.rs`.
    - Items are always enabled and answer "No split view on screen." without a pair (greying: later).
    - `NOT_IN_THE_MENUS` gains `split.resize`. `unkeyed_by_design` gains Focus Other Page, Swap Pages, Separate Split Tabs, Close Both Pages.

12. **Room for several windows (#29).** Nothing in split view names a window:
    - Pairs live in `Strip`.
    - Commands act on `state.strip` ("this window's current space").
    - The reconcile and the pane geometry take a `&Strip` and bounds, not `state`.
    - `settle_on_screen` is written per strip, so #29 can call it per window.
    - #29 must not reuse the `window.*` entity name for window management without a rename plan (6 commands already use it), and must map `cmd-n` in `pc_accel` (absent today; D-06 says Ctrl+N would collide).

13. **Not done this round:** see the last section.

## Shared skeleton (Task 0; every stream codes against it, nobody renames it)

One builder, on `feat/split-view`, **time box 90 min.** It changes no behaviour with the flag off. With it on, the items answer "not built yet".

- **Blueprint:**
  - `flags.rs`: `split_view` in the struct, `Stored`, `From`, `all()`, `fields()` (Section::Tabs, decision 1's Mac text).
  - `keymap.rs`: the three Mac rows; `pc_accel` `cmd-alt-n`; `for_pc` drops `split.focus` arrows.
- **Domain:**
  - `tabs/split.rs` (new): `TabPair`, `PAIR_MIN`, `PAIR_MAX`, `OnScreen` (`contains`, `iter`), and `impl Strip` stubs that keep today's answers: `pair_of` returns None, `on_screen` is real (`focused = selected`, `partner = None`), `make_pair`/`separate`/`swap_pair`/`resize_pair` return false, `pairs_hold` does nothing.
  - `Strip.splits` field.
  - `BrowserState::on_screen(id)` (real for the stub: `strip.selected == Some(id)`) and `settle_on_screen()` (no-op).
  - `events.rs`: `SplitMade { left, right }`, `SplitSeparated { tab }`, `SplitSwapped { tab }`, `SplitResized { tab, permille }`, with `apply` calling the stubs. `persistence` is the pair's tabs' (Never if either is private), with no `_` arm. `TabLife`'s apply switches to `on_screen(id)` (same behaviour with the stub).
  - `crates/emblem-store/src/persisted.rs`: the four arms (they write the session).
  - `session.rs`: `SessionPair` and the two `splits` fields, skipped when empty; capture writes none; the reader ignores them.
- **Engine:**
  - `cmds/split.rs` (new): six specs with params, surfaces, flag `available`, examples; bodies `Unavailable "not built yet"`.
  - `cmds/mod.rs`: the group (test 25 → 26).
  - `tests/cmds.rs` `EXPECTED`: six rows, 129 → 135.
  - `apps/emblem-bench/src/main.rs` `HELP`: the six ids (string only: the file's `cfg` sites are untouched).
- **App:**
  - `menu.rs`: decision 11, `split_on`, `key_flags`.
  - `ui/win_menu.rs`: the rows.
  - `ui/os_copy.rs`: the `flags.split_view` PC arm.
  - `ui/layout.rs`: `Input.split: Option<u16>`, `Plan.pages: Vec<Rect>` (one rect today).
- **Docs:** `parity-mac-windows.md` D-06 text (Split keys per OS, AltGr note) and a feature-table row "Split view (flag, off)" (Mac 🟡, Windows 🟡). `docs/emblem/windows-status.md` "Incoming changes": one entry listing what Stream C and the Windows checklist need.
- **Tests (behaviour, not source greps):**
  - flag defaults off and has a field.
  - `Keymap::default()` binds the three chords only with the flag, and there are no duplicates for each flag combination.
  - `for_pc()` binds `ctrl-alt-n` → `split.open` with the flag and has no `ctrl-left`/`ctrl-right` binding.
  - `win_accel::match_key` with the flag on: Ctrl+Left/Right (0x25/0x27) → `None` (the page keeps it), Ctrl+Alt+N → `split.open`; with the flag off, Ctrl+Alt+N → `None`.
  - the bar with the flag off equals `TODAYS_MENUS`; with it on, Tabs has the seven items in order.
  - the App Menu for `Chrome::Mac` and `Chrome::Windows` has the rows with the right hints.
  - the os_copy no-Mac-words test covers the new field.
  - registry 135 and `EXPECTED`; groups 26.
  - split events' persistence (a private member gives `Never`, and `Persisted::from_event` gives `None`).
  - a session document without `splits` round-trips byte-identically.
  - `layout::plan` returns one page rect with `split: None`.
  - every existing test green.

## Streams (at most three at once; disjoint files)

### Stream A: domain and engine (branch `split-a`, time box 4 h)
Decisions 2–5, 9, and the domain half of 8.
- **Owns:** `crates/emblem-domain/src/tabs/{split,strip,lifecycle}.rs`; `tabs/mod.rs` (the `Life::Active` doc only); `state.rs` (`on_screen`, `settle_on_screen`, the insert-after-pair rule in `TabOpened`, the pair move in `TabMoved`); `session.rs` (capture, reader, restore of pairs); `crates/emblem-engine/src/cmds/{split,tab,session,spaces,settings,window}.rs` (in `tab.rs` only `on_crash`, the wake calls and `split.open`'s helpers; in `window.rs` only the probe's `split`; in `settings.rs` only the `split_view` on-hook that wakes the partner); the wake helpers in `cmds/mod.rs` (`select_and_wake`, `select_and_wake_in`, `wake`, nothing else); `engine.rs` (`float_what_was_left`, the refused-restore rule); new `crates/emblem-engine/tests/split.rs`.
- **Does not touch:** `events.rs`, `persisted.rs`, `blueprint/**`, any `apps/` file, any platform crate.
- **Tests (fake web engine, `World::test_world`):**
  - `split.open` gives a blank right tab, paired, selected, `FocusField`, no `CreateView`. Navigating it makes a `CreateView`, and its `TabLife` lands `Active` while the left page stays `Active`.
  - Select outside the pair: both `Background`. A tick 15 min later sleeps both. Selecting the left page gives two wake effects (`RestoreView` ×2).
  - `split.focus` left/right/other changes the selection, emits no effect, and both stay `Active`.
  - swap (order and `1000 − permille`), separate (the partner goes `Background`), `closeBoth` (two `TabClosed`, two closed entries, two reopens, no pair).
  - Close one page: the other is selected and `Active`, and the pair is gone.
  - Pin a member: separated. `tab.move` of a member: both move. ⌘T inside a pair goes after the pair. `tab.moveToSpace` of a member: separated. Navigating a pane to `emblem://settings`: separated.
  - A private `split.open` gives a private partner. `split.open {tab}` with mixed kinds is refused.
  - A crash in the unfocused page reloads once.
  - `float_on_leave`: moving focus between panes asks nothing; leaving the pair asks for the tab left.
  - Critical pressure never sleeps the partner.
  - Flag off with a pair on screen: the partner goes `Background` and commands are `Unavailable`. Flag on again: the partner wakes.
  - `space.enter` away and back: both `Background` while parked, then both on screen again.
  - Session: a pair round-trips; indices skip private and bench tabs; bad entries (out of range, equal, non-adjacent, pinned, dropped neighbour) are dropped; restore wakes both pages.
  - **R1 property test:** about 500 random sequences of split, tab, space and pressure commands. After each step: at most two `Active` tabs; `Active` ⊆ on-screen; every on-screen tab with a view is `Active`.
  - Probe shows `split`.

### Stream B: shared UI and the Mac (branch `split-b`, time box 5 h)
Decisions 7, 8, 11 (behaviour), and decision 10 on the Mac.
- **Owns:** `apps/emblem/src/ui/{window,page_slot,layout,sidebar,tab_row,toolbar,offer_list,save_prompt}.rs`, `apps/emblem/src/ui/pages/newtab.rs` (the focused-pane rule only), new `apps/emblem/src/ui/split_view.rs` (pane geometry, divider, pair row, click → command), `crates/emblem-sys-mac/tests/window.rs` (one case).
- **Does not touch:** `menu.rs`, `app.rs`, `wiring.rs`, `win_menu.rs`, any crate except that one sys-mac test file.
- **No new `cfg` in shared files.** `window.rs` (4), `save_prompt.rs` (3), `offer_list.rs` (1), `layout.rs` (1) and `toolbar.rs` (1) keep their counts, or `parity-sites.txt` and the registry change in the same commit.
- If a domain helper is missing, read `Strip.splits` directly and say so in the devlog.
- **Tests (pure functions, run in both CI jobs):**
  - `split_view::panes` for both `Chrome::Mac` and `Chrome::Windows`: two rects plus an 8 pt gap plus 2 pt marker bands fill the area; permille is clamped; a drag maps to permille and a double-click to 500.
  - The reconcile with `FakePages`: both surfaces placed and the others hidden; the partner is never hidden while the pair is on screen; flag off places only the selected page; a keyboard lost from a hidden page goes to the focused one.
  - `click_command(state, surface)`: the partner's surface → `split.focus {side}`; the focused one → none.
  - `sidebar::split` and `other_layer` give one row for a pair; dragging the pair row gives one `tab.move`.
  - The new-tab page is drawn only in the focused pane.
  - The offer/save anchor rect is the focused pane's.
  - The Mac real-window suite case: two visible containers; a synthetic click in each routes to its own surface; hiding one leaves the other placed.

### Stream C: Windows host (the Windows agent, on the PC; branch `split-c`, time box 1.5 h)
Decision 10 on Windows.
- **Owns:** `crates/emblem-sys-win/src/host_view.rs` only.
- **Does not touch:** anything else. The Mac side can't build it.
- **Tests:**
  - unit tests in `host_view.rs`: `page_at` (two rects; the gap hits nothing; DPI-scaled rects).
  - the full-screen rule as a test of the state machine if it can be lifted out, otherwise a case in `crates/emblem-web-wv2/tests/wv2.rs` (live): two placed pages, the right one enters element full screen, `place(left)` keeps it full screen, `hide(right)` leaves it.
- It can run in parallel with A and B (disjoint files). It merges last.

**Merge order:** Task 0 → A → B → C, each into `feat/split-view`. Then the checks below, then a PR (template filled: shared code; Mac checked by the drive; Windows by the checklist) for the owner to merge.

## Verification

1. `cargo test --workspace --locked --no-fail-fast` (only `rank_perf`, #64, may fail under load). `scripts/ci-local.sh` must pass: fmt, clippy `-D warnings`, `cargo xtask verify` (expect **135 commands**, `parity ok` with an unchanged site count), deny, notices. The Mac real-window suites by hand: `emblem-sys-mac` `tests/window.rs` (plus the new case) and `emblem-web-wk` `tests/wk.rs`. Numbers go in the devlog.
2. **Mac real-app drive** in a throwaway test world (bench bundle `target/bench/Emblem.app`, launched with `--world splitqa<pid>`; loopback fixture pages only).
   - Find the app's pid from the world's pid file. **Address System Events as `first process whose unix id is <pid>`, never by name**: the owner's own Emblem may be running.
   - Menu clicks through that process's menu bar.
   - **No typed text** (the owner's Thai layout). Key codes only inside an osascript call that first checks that same process is frontmost, and stops if not. Addresses go through `emblem-bench raw tab.navigate`.
   - **Scroll and click events posted to a single pid do not reach GPUI** (found 2026-12-11): a real click needs the real cursor, so only when the owner is away (HID idle time), else note it as not machine-driven.
   - Steps:
     1. `settings.setForTest flags.split_view true`. Tabs shows the seven items. The App Menu (sidebar header button) shows them with ⌥⌘N, ⌃←, ⌃→.
     2. Load page A. Tabs > Split Current Page: probe shows the pair, with the right page selected and blank. Screenshot (`screencapture -l <window id>`): the new-tab page is in the right pane, the left page is live, there is a gap, and the marker is on the right.
     3. Navigate the right page to B. Probe: both `Active`. `page.text` of the left (unfocused) page answers.
     4. Focus Left Page by menu: the toolbar shows A. Click inside the right pane (frontmost checked, owner away): the focus moves to B.
     5. Swap Pages, then Separate Split Tabs, then split again, then Close Both Pages, each by menu, with the probe after each.
     6. `split.resize 300` by the bench, then a screenshot. One real divider drag if a safe scripted drag exists, otherwise noted as not machine-driven.
     7. Select a third tab: probe shows both pair tabs `Background`. `tabs.pressureForTest critical` sleeps them. Select the left page: both wake.
     8. A private pair; quit by menu; scan the world's folder (`~/Library/Application Support/Emblem (splitqa<pid>)`) and its WebKit stores for the private URL: none (R4). A normal pair; quit; relaunch: the pair is back and both pages are live.
     9. Flag off: the bar equals the flags-off bar, and ⌥⌘N (key code, frontmost checked) reaches a loopback page's key listener.
   - Not machine-driven: a real ⌃←/⌃→ (Mission Control's), and the trackpad feel of the divider.
3. **Windows checklist (for the Windows agent, separate machine):**
   - [ ] Pull `feat/split-view`. Run `pwsh scripts/ci-local.ps1`: all green; record passed/failed/ignored and the `parity ok` line.
   - [ ] Live suite `crates/emblem-web-wv2/tests/wv2.rs` with Stream C's case: record the result.
   - [ ] Release `emblem.exe --world split-win`. Settings > Tabs > "Split view": the help says "Emblem menu > Split Current Page (Ctrl+Alt+N)", with no Mac glyphs.
   - [ ] App Menu: the split rows; "Split Current Page" shows `Ctrl+Alt+N`; Focus Left/Right show no hint.
   - [ ] Ctrl+Alt+N on a loaded page: the right pane shows the New Tab page and the address field has the keyboard; the left page stays live. Navigate the right page (keyboard if the session is unlocked, else the IPC path from `windows-qa-2026-12-03.md`).
   - [ ] Click in the left page, then the right page: the focus marker and the toolbar follow each click (checks Stream C's hit-test and `GotFocus`).
   - [ ] With split on: Ctrl+←/→ in a web page's text box and in the address field move by word and do **not** switch panes.
   - [ ] Drag the divider: the panes follow live, with no flicker or region (rounded corner) artefacts; release commits; double-click evens it out. Check the drag still works when the pointer passes over a page (the precedent is the sidebar edge).
   - [ ] A video's full-screen button in the right pane: it stays full screen (it doesn't drop out on the next frame); Esc returns; the left page is still placed.
   - [ ] Swap, Separate, Close Both Pages from the App Menu.
   - [ ] Quit (Ctrl+Shift+Q) and relaunch: the pair comes back with both panes drawn (address and scroll only: G-08).
   - [ ] A private pair: quit; search `%LOCALAPPDATA%\Emblem (split-win)` for the private URL: none.
   - [ ] Flag off: the pair is drawn as two rows; Ctrl+Alt+N reaches a page's keydown listener.
   - [ ] Task Manager: with a pair on screen, one more WebView2 renderer than without; idle CPU within the known 1.4–1.9 % band (D-14; don't compare with the Mac).
   - [ ] If a second monitor with another scale is available: move the window across; both panes stay aligned.
   - [ ] If a Polish or other AltGr layout is available: AltGr+N in a page text box. Record what happens (D-06 note).
   - [ ] Write the results under "Needs Mac verify" / the devlog.
4. Docs: `docs/emblem/search-menu-parity.md` Split row (done, flag, keys per OS); parity registry D-06 and the feature row; a devlog `log/devlog/2026-12-XX-split-view.md` with the numbers, the `[decided-by-agent]` calls and "Still open".

## Risks / review focus

1. **R1 with two Active tabs:** every path that wakes or sleeps (select into and out of a pair, close one page, crash and its one reload, critical pressure, tick, space switch, restore, flag off with a pair on screen, reopen after Close Both) leaves exactly the on-screen tabs `Active`, never more than two, and never a view on a tab that's neither on screen nor `Background`. `settle_on_screen` must not run (or must cost nothing) with no pair.
2. **Pairs that stop holding:** pin, move, moveToSpace, `emblem://` navigation, a pop-up or duplicate from a pane (lands after the pair), ⇧⌘T after Close Both, a restore where one page was private, a session hand-edited with bad indices.
3. **Keys on Windows:** Ctrl+←/→ must never be taken from text, in Emblem's field or in pages, with the flag on or off. Ctrl+Alt+N vs AltGr. `pc_accel` must have the entry, or the binding silently vanishes.
4. **Two native views at once:** clicks route to the clicked page (Windows `WM_PARENTNOTIFY` ordering vs `GotFocus`); the keyboard follows the focused pane after a pane closes; Windows element full screen survives the other pane's `place`; the Mac's `held_by_webkit` path with the partner placed beside it.
5. **Nothing GPUI draws can sit over a page:** the marker, the waiting-dialog strip, the divider and the empty-pane text must all be in the gaps and bands. The offer list and save prompt (overlay panels) anchor on the focused pane.
6. **Session compatibility:** a document with no pair is byte-identical; 0.1.3 reading a split document ignores `splits` (unknown field) and keeps both tabs.

## Not done, and why

- Vertical splits and more than two pages: the model and the session shape leave room, but no one asked for it in this round.
- Dragging a tab onto a page's edge to split, and "Open in Split View" in a tab's context menu: these need a drop target over a native view.
- Greying the split items when there is no pair: needs a per-item menu listener (as in P3e).
- Copying a pinned page into a split (Search does this): Emblem refuses instead, which is simpler and recorded.
- Collapsing to one pane in a very narrow window: the panes just clamp.
- Focus Left/Right keys on Windows: the natural chords are taken by word moves (decision 6). A later owner call can pick others.
- Several windows: #29, separate plan.
