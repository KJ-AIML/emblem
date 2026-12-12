# 2026-12-11: split view, Stream A: domain and engine (`split-a`, #28)

Plan: `docs/plans/2026-12-11-emblem-split-view-plan.md`, "Stream A". Base `275f256` (Task 0).

## What landed
- **Domain, `tabs/split.rs`.** The `Strip` stubs are real now.
  - `make_pair` refuses unless the pair would hold. `separate`, `swap_pair` (the pages change places in the strip too; the share becomes `1000 - permille`), `resize_pair` (clamped 200..=800).
  - `pairs_hold` drops a pair whose pages are gone, not adjacent, pinned, an internal page or a reader (any `emblem:` address), of two kinds (private and not), or in an earlier pair.
  - New helpers: `partner_of`, `shown_pair(split_on)`, `can_split`, `insert_after_on_screen`, `move_keeping_pairs`.
- **Domain, `state.rs`.**
  - `apply` now calls `apply_event`, then `settle_on_screen()` when some strip had or has a pair. With no pair anywhere it is one check per strip (at most 32 spaces) and nothing else.
  - `settle_on_screen` runs `pairs_hold` on every strip. On-screen tabs with a view become `Active`; every other tab with a view becomes `Background`. Parked strips have no `Active` tab.
  - `TabOpened` (flag on) lands after the pair on screen. `TabMoved` (flag on) moves a pair as one, and a plain tab dropped between two pages goes after the pair. `TabSelected` stamps `last_used` on every tab on screen before and after.
  - New `BrowserState::shown_pair()`.
- **Domain, `session.rs`.** `capture` writes `splits` by the pages' places among the saved tabs. A pair with a page that is not saved (private, bench) is not written (R4). `from_json` reads `splits` one entry at a time. `restore` / `restore_spaces` keep only the pairs that hold, and an orphan space's pairs follow its tabs. A document with no pair is byte-identical.
- **Engine.**
  - `cmds/split.rs`: the six bodies (decision 5). Outputs are unchanged from Task 0 (`SplitShown`). New `SplitShown::of(pair, focused)`.
  - `cmds/mod.rs`: `wake_partner(ctx, strip, focused, space)` and `wake_partner_anyway`. `select_and_wake` calls `wake_partner`. `close_tab`, `space.enter` (`arrive`), `tab.moveToSpace` and `session.restore` call it with the strip as it will be.
  - Closing a page, or moving it to another space, selects its partner.
  - `on_crash`, `restore_refused`, `tab.navigate` and `tab.reload` ask `on_screen`, not `selected`. `float_what_was_left` asks nothing while the tab left is still on screen.
  - `settings.set`: turning `split_view` on wakes the selected tab's partner. Turning it off needs no code: the state steps the partner back to `Background`.
  - `session.restore` emits `SplitMade` (+ `SplitResized` when the share is not 500) for each restored pair, then wakes both pages.
  - `window.probe` has an optional `split {left, right, permille, focused}`. It is absent with the flag off, with no pair, and for a private pair outside a test world.

## Numbers
- Commits: `6f134f3` (domain), `ea1e7b2` (engine wake and on-screen rules), `8d9ef2a` (the six commands, the flag's wake, the probe, tests). Each builds.
- New tests: 32. Rewritten: 3.
  - domain `tabs/split.rs`: 6 new. `the_skeleton_keeps_todays_answers` was replaced.
  - domain `session.rs`: 3 new. `the_reader_ignores_splits_for_now_and_keeps_both_tabs` became `the_reader_reads_splits_and_keeps_both_tabs`.
  - domain `state.rs`: 2 new (two `Active` pages; a parked pair has no `Active` page).
  - engine `tests/split.rs`: 21. They cover every item of the plan's Stream A list, plus `closeBoth` of the last two tabs, `closeOthers` from a sleeping pair, and the no-pair message on both surfaces.
  - engine `tests/cmds.rs`: `split_commands_are_unavailable_until_the_flag_is_on_and_then_not_built_yet` became `split_commands_are_unavailable_until_the_flag_is_on`.
- R1 property test: 500 sequences of 20 to 39 steps each. It covers split, tab, space, flag, pressure, tick, crash, `closeOthers` and `duplicate`.
  - After every step it checks three things: at most two `Active` tabs; `Active` ⊆ on-screen; every on-screen tab with a view is `Active`. It also checks that the state and the fake web engine agree on views.
  - 1,367 steps end with a live pair on screen; the test requires more than 1,000.
  - Turning `settle_on_screen` off fails 18 of the 20 split tests, the property test among them.
- Gates on this Mac (load average 9 to 13):
  - `cargo fmt --all --check`: ok. `cargo clippy --workspace --all-targets --locked -- -D warnings`: ok.
  - `cargo xtask verify`: OK, `commands-complete ok (135 commands)`, `parity ok (257 OS branches in 32 files, 40 registry entries)` (unchanged: no `cfg` added). The first run failed only in its `tests` gate on the timing test below; the second run was all OK.
  - `cargo test --workspace --locked --no-fail-fast`: **3,228 passed, 1 failed, 153 ignored**, 60 suites (Task 0: 3,198 / 0 / 153, 59 suites).
  - The one failure is a timing test, `emblem-domain` `tests/reader.rs` `the_hostile_shapes_are_read_in_linear_time_with_no_clock_but_one` ("foster parenting: 4.44 s"). Run alone, all 32 of that suite passed in 5.8 s. It is load, like `rank_perf`, and Stream A does not touch the reader.

## Deviations `[decided-by-agent]`
- **`tab_menu.rs` touched (not in A's list).** `tab.closeOthers` used `select_and_wake`. That now also wakes the partner, which the same command then closes: a view made and destroyed for nothing. It now emits `TabSelected` and calls `wake` for the kept tab only. Test: `close_others_from_a_sleeping_pair_wakes_only_the_tab_kept`.
- **`tab.navigate`'s and `tab.reload`'s "selected" became "on screen".** These are wake calls in `tab.rs`. Without the change, a sleeping partner given an address would not load.
- **Flag-dependent rules live in `state.rs`, not in `Strip`.** "After the pair" for `TabOpened` and "move as one" for `TabMoved` hold only with the flag on. With it off a pair is two plain tabs, as decision 1 says: ⌘T between them, or dragging one, breaks the pair.
- **`settle_on_screen` runs when a pair exists before or after the event**, not "on `SettingsChanged`/`Split*`". This covers `SplitSeparated`, a pair dropped by the event, and the flag turning off, all through one rule.
- **`split.open {tab}`** moves `tab` right of the selected tab (`TabMoved`), separates it from any pair first, and selects it. With a pair on screen, `split.open` (with or without `tab`) focuses the right page, as the plan says.
- **`split.open` from a script** opens a bench tab (R4) within the script's cap. Unlike `tab.new` from a script, that tab is selected: the command is about the selection.
- **A page closed from a pair** selects its partner, before the opener rule. Without a pair, `close_tab` is unchanged.
- **Session reader:** a pair must be adjacent in the file (`right == left + 1`) and both entries must be kept. A missing or bad `permille` is 500; others are clamped. Pins and internal pages are judged at restore by `make_pair`.

## What Stream B must know (the API to call)
- The pair on screen: `state.shown_pair() -> Option<&TabPair>` (`TabPair { left, right, permille }`). `None` means draw the selected tab alone; it already accounts for the flag. Per strip: `strip.shown_pair(split_on)`.
- The focused page: `state.strip.selected`. Which side: `pair.left == selected`.
- The partner: `state.strip.on_screen(split_on).partner`, or `strip.partner_of(tab)`, or `pair.partner(tab)`.
- On screen: `state.on_screen(id) -> bool`. Both pages: `strip.on_screen(split_on).iter()`, focused first.
- A tab's pair, for sidebar rows (any strip, any flag): `strip.pair_of(tab)`. Pairs are always adjacent, left first, so a pair row is `pair.left` followed by `pair.right`.
- Commands: `split.focus {side: "left"|"right"|"other"}` for a click in the partner's pane. `split.resize {permille}` on divider release (500 on double-click). Drag a pair row with one `tab.move {id: pair.left, to}`. The named page ends at `to`; with `id: pair.right`, the left page lands at `to - 1`.
- Dialogs: `state.shown_dialog()` is still the selected tab's only. For the unfocused pane's "asking something" strip, read `partner.dialogs.first()`.
- Can a tab be split (to grey a menu later): `strip.can_split(tab)`.

## Still open
- Stream B (UI, Mac host), Stream C (Windows host), then the Mac drive and the Windows checklist.
- `split.open {tab}` and "Open in Split View" from a tab's context menu are not wired in the UI (out of scope this round).
