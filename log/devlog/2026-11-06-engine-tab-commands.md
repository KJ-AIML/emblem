# 2026-11-06: tab, tabs, window and session commands; lifecycle and crash recovery wiring (R1, R5)

Task 13 of the P0 to P2 plan. The first real commands: they connect the domain's lifecycle (which tabs keep a web view, R1) to the web engine's effects, and turn the web engine's reports into events (crash recovery, R5).

## What landed

- **`crates/emblem-engine/src/cmds/`**: `mod.rs` (`all()`, the shared params `NoParams {}`, `MaybeTab {id?}`, `OneTab {id}`, and the helpers `target`, `wake_effect`, `select_and_wake`, `wake`, `test_world_only`), `tab.rs` (16 commands), `tabs.rs` (3), `window.rs` (2), `session.rs` (1). 22 commands; `cargo xtask verify` prints `commands-complete ok (22 commands)`.
- **R1 wiring.** A selection runs `lifecycle::on_select` and carries out its `Wake`: `CreateView` for a `Record` and for a `Crashed` tab, `RestoreView` for a `Sleeping` one. `tab.new` creates the view at once (selected, or `Background`); `tabs.tick` turns each `Sleep` into `TabLife Sleeping` plus `DestroyView {snapshot: true}`. `session.restore` gives only the selected tab a view: 50 restored tabs, one `CreateView`.
- **R5 wiring** (`tab.webEvent`, `ContentCrashed`): the selected tab whose reload is not spent becomes `Crashed {auto_reloaded: true}` and gets one `Reload`; a `Crashed {auto_reloaded: true}` tab stays as it is; a tab off screen with a view becomes `Crashed {auto_reloaded: false}` and gets a new view when it is next selected. `Committed` and `Title` update the tab; the rest change nothing (the engine resolves the waits before the command runs).
- **`Event::PressureChanged(Pressure)`** in `emblem-domain` (persistence `Never`; `Persisted::from_event` gives `None`), so `tabs.memoryPressure` can set the pressure the later ticks use.
- **`Ctx::ids_mut`** (`pub(crate)`), for `SessionDoc::restore`, which takes the `IdGen`.
- **`emblem-engine` depends on `emblem-blueprint`** (L4 on L1), for `TabsPosition` in `window.toggleTabsPosition`.
- **`HELP`** in `apps/emblem-bench/src/main.rs` lists the 17 SCRIPT commands, one per line.

## Numbers

- 34 integration tests in `crates/emblem-engine/tests/cmds.rs` (the brief's 8, the rulings' tests, and one per command family, a registry test with the surfaces of every command, and `every_example_runs_as_documented`, which runs every example through `Engine::execute` on a fixture and checks its `Expect`); 3 unit tests in `cmds/mod.rs`; 2 in `emblem-domain` for the new event.
- RED: with `cmds::all()` still empty, 33 of 34 failed (`NotFound`); the one that passed was `every_example_runs_as_documented`, which has nothing to run without commands. GREEN: 34 of 34.
- 12 mutations of the command code, each caught: a reload for a crashed selected tab, no wake after close, `last_used = 0` for a new tab, no `clean_link`, a bench tab that takes the selection, no view for a selected tab without one on navigate, the probe showing private tabs, a view for every restored tab, no `PressureChanged`, ticks always critical, no `RestoreView` for a sleeping tab, no `Crashed` mark off screen.
- A `HELP` without `window.probe` made the `commands-complete` gate fail with one finding (reverted).
- `scripts/ci-local.sh`: exit 0; 567 tests pass across the workspace.

## Decided by agent

- `[decided-by-agent]` **Ruling 1 is done through `TabOpened`:** `Tab::new(id, now)` stamps `last_used = now`. Nothing else wakes a tab off screen: `tab.reload` and `tab.navigate` of a tab without a view that is not selected only change the URL (or nothing), and the tab loads when it is selected.
- `[decided-by-agent]` **A `Crashed` tab wakes with `CreateView`, not `Reload`.** (Superseded by fix round 1, see below: the crash model changed.)
- `[decided-by-agent]` **A crash report for a tab without a view (record, sleeping, crashed) is a late report and changes nothing.**
- `[decided-by-agent]` **`tab.close` sends `DestroyView {snapshot: false}` for a tab with a view and for a sleeping tab**, so the web engine also drops the state it kept for a sleeping tab. `emblem-web-wk` (Task 16) must treat a `DestroyView` for a sleeping tab as "forget what you keep for it". (Fix round 1: a crashed tab has nothing in the web engine, so closing it sends nothing.)
- `[decided-by-agent]` **`tab.reopen` is `TabOpened` (the closed tab, `last_used = now`), `TabMoved` to its old index, then the selection and its `CreateView`.** `TabOpened` takes the tab off the closed list. Off (`Unavailable`) when nothing was closed.
- `[decided-by-agent]` **`session.restore` is refused (`Unavailable`) when the strip already has tabs**: each `TabOpened` lands after the selected tab, so a restore into a strip with a selection would reverse the order. It is a start-up command. `doc: null` is a bad doc (`BadParams`); with no session the app sends `{"version": 1, "tabs": []}` and gets one blank tab.
- `[decided-by-agent]` **`tab.new` with a URL also runs `clean_link`**, as `tab.navigate` does; a URL that `SiteUrl::parse` refuses is `BadParams`.
- `[decided-by-agent]` **Answers:** `tab.new`, `tab.newPrivate`, `tab.reopen`: `{id}`; `tab.selectIndex`, `tab.selectNext`, `tab.selectPrev`: the id selected, or `null`; `tabs.*`: `{slept: [id]}`; `window.toggleTabsPosition`: the new position; `session.restore`: `{tabs, selected}`; the rest `null`.
- `[decided-by-agent]` **`window.probe`** gives each URL without credentials, a life in `Life`'s own wire form, and `selected: null` when the selected tab is a hidden private tab (naming it would say a private tab exists).
- `[decided-by-agent]` **`tab.back`, `tab.forward` and `tab.crashForTest` on a tab without a view are `Unavailable`** (there is no page to move in or to kill).
- `[decided-by-agent]` **Commands without params take `{}`** (`NoParams {}`, `deny_unknown_fields`), not `null`.
- `[decided-by-agent]` **The tests are in `tests/cmds.rs`**, an integration test, for the testkit reason Task 12 gave. `cargo test -p emblem-engine cmds` filters by test name and so runs none of them; `cargo test -p emblem-engine --test cmds` runs them.

## Still open

- (Closed in fix round 1: the state and the web engine no longer disagree about a crashed tab's view.)
- **Task 14:** `Committed` should also emit `Visited` (history).
- **Task 17:** run `session.restore` once at start with `{"doc": <the stored JSON, or {"version":1,"tabs":[]}>}`.
- `session.restore` persists one whole session document per restored tab (50 tabs: 50 small writes, the last one wins). Cheap, but a batch could do it in one.

## Fix round 1 (review): the crash model keeps the views truthful (R1, R5)

The review found a Critical bug, confirmed with a probe. After an on-screen crash, the reloaded live view sat in `Crashed {auto_reloaded: true}` with `surface: None`. The consequences:
- `tick` and memory pressure never put it to sleep;
- `tab.back` and `tab.forward` were `Unavailable`;
- navigate, reload and reselect each made a second `CreateView` over the live view.

An off-screen crash also left a dead view behind that the state did not know about.

**The new model (controller ruling):**
- **`Tab::reload_spent: bool`.** This is runtime only. It is not in `SessionDoc`; restored, new and reopened tabs start with it clear. `Event::TabCrashReloaded(TabId)` sets it (persistence `Never`; `Persisted::from_event` gives `None`). `BrowserState::apply` clears it for a `TabLife` with a view life and a surface, which is the answer to a successful `CreateView` or `RestoreView`. That only happens on a person's action or for a new tab, so the reload cannot loop.
- **An on-screen crash with the bit clear** gives `TabCrashReloaded` plus `Reload`. Life and surface stay the same: the tab is still `Active` with its view. It goes to the background, sleeps, and moves back and forward like any other tab.
- **An on-screen crash with the bit set, or any off-screen crash,** gives `TabLife Crashed {auto_reloaded: <the bit>}` plus `DestroyView {snapshot: false}`. `Crashed` now means "no view", in the state and in the web engine. A later wake (`wake_effect`) makes a clean `CreateView`, and `auto_reloaded` only drives the window's message.
- **A crash report for a tab without a view** is a late report and changes nothing.
- **`tab.close`** no longer sends `DestroyView` for a crashed tab, since there is nothing left to drop.
- **`tab.navigate` on a selected sleeping tab** sends `RestoreView` and then `Navigate`, instead of a `CreateView` that would lose its back list.
- **`FakeWeb` keeps the set of tabs that hold a live view** (`live()`): `CreateView` and `RestoreView` add the tab, `DestroyView` removes it. `overwritten` lists every view that was made over one still alive. In `tests/cmds.rs`, `World::exec` and `World::web_event` check after every step that the tabs with a view in the state are exactly `live()` and that `overwritten` is empty. So every lifecycle test, crash test, and the example runner checks R1 at each step.
- **New tests:**
  - `on_screen_crash_keeps_view_and_reloads`;
  - `second_crash_after_reload_destroys_view_and_marks_crashed`;
  - `off_screen_crash_destroys_view`;
  - `reselect_crashed_creates_clean_view`;
  - `crash_an_hour_after_reselect_reloads_again`;
  - `navigate_a_selected_sleeping_tab_restores_it_then_loads`;
  - 3 domain tests, 1 testkit test.

  `crash_reloads_once_not_twice` now asserts the new model, and `crash_unselected_waits_for_selection_to_reload` checks the life in its second half. `closing_a_tab_drops_what_the_web_engine_keeps` asserts exactly `DestroyView {tab: b, snapshot: false}`, and that closing a crashed tab sends nothing.
- **Numbers:**
  - RED: 12 of 40 failed. The old code broke the invariant in `every_example_runs_as_documented` too: the example's on-screen crash left a live view the state did not count.
  - GREEN: 40 of 40.
  - 7 mutations of the new code were all caught (one survived at first, so I added the "closing a crashed tab" assertion).
  - `scripts/ci-local.sh`: exit 0, 577 tests.
- **For the owner's notes:** on the real world, the SCRIPT `tab.select*` commands answer with tab ids that can be private tabs. The probe hides them, the selection answers do not.
