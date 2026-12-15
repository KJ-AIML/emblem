# 2026-12-11: split view, Task 0: the shared skeleton (`feat/split-view`, #28)

Plan: `docs/plans/2026-12-11-emblem-split-view-plan.md`, section "Shared skeleton (Task 0)". Base `0f44521` (main `5f705f1` + the plan).

## What landed
- **Blueprint.**
  - Flag `split_view`, off by default (R6), the 12th flag. Its switch is under Settings > Tabs, "Split view", with the Mac help from decision 1 (`flags::SPLIT_VIEW_HELP`).
  - Keymap, only with the flag: `split.open` ⌥⌘N, `split.focus {left}` ⌃←, `split.focus {right}` ⌃→.
  - `pc_accel` maps `cmd-alt-n` to `ctrl-alt-n`. It also returns `None` for `ctrl-left` and `ctrl-right`, so `for_pc` never binds them. On a PC, Split Current Page is Ctrl+Alt+N and Focus Left/Right have no key.
- **Domain.**
  - `tabs/split.rs`: `TabPair` (clamped to 200..=800), `PAIR_MIN`, `PAIR_MAX`, `PAIR_EVEN`, `OnScreen { focused, partner }` (`contains`, `iter`), and the `impl Strip` stubs. `on_screen` gives the selected tab alone. `pair_of` returns `None`. `make_pair`, `separate`, `swap_pair` and `resize_pair` return false. `pairs_hold` does nothing.
  - New field `Strip.splits`.
  - `BrowserState::on_screen(id)` and a no-op `settle_on_screen()`. `TabLife`'s apply asks `on_screen` and gives the same answer as before.
  - Events `SplitMade`, `SplitSeparated`, `SplitSwapped`, `SplitResized`. Their `persistence` is the pages' own; `SplitMade` is `Always` only when both pages are. `persisted.rs`: the four write the session.
  - Session: `SessionPair`, plus `splits` on `SessionDoc` and `SessionSpace`, skipped when empty. Capture writes none, and the reader ignores them.
- **Engine.**
  - `cmds/split.rs`: the six specs. UI and SCRIPT, with examples. `available` only with the flag ("Turn on Split view in Settings > Tabs."). Every body answers `Unavailable` "split view is not built yet".
  - The registry has 135 commands in 26 groups. The bench `HELP` lists the six ids.
- **App.**
  - `menu.rs`: with the flag, Tabs gets a separator and seven items after the Previous Tab / Search Tabs… group. `MenuModel.split_on`, and `key_flags` carries `split_view`.
  - `ui/win_menu.rs`: with the flag, a rule and the same seven rows after the current-tab rows. They carry each OS's hints.
  - `ui/os_copy.rs`: the PC help for the switch.
  - `ui/layout.rs`: `Input.split` and `Plan.pages`.
- **Docs.** D-06 now has the split keys for each OS and the AltGr limit. The feature table has the row "Split view (flag, off)". `windows-status.md` "Incoming changes" has an entry for Stream C and the Windows checklist.

## Numbers
- `cargo test --workspace --locked --no-fail-fast`: **3,198 passed, 0 failed, 153 ignored**, 59 suites.
  - An earlier per-crate run, while the machine was busy (load about 15), failed `emblem-store` `load_history_of_30k_rows_does_not_scale_with_rows_times_cap` once (3.07 s). It is a timing test, like `rank_perf`, and it passed in the full run.
- `cargo xtask verify`: OK, `commands-complete ok (135 commands)`, `parity ok (257 OS branches in 32 files, 40 registry entries)`. The parity numbers did not change: no `cfg` was added.
- `cargo fmt --all --check`: ok. `cargo clippy --workspace --all-targets --locked -- -D warnings`: ok.
- 15 new tests:
  - blueprint 3: the flag and its field; the Mac keys only with the flag, with no duplicates across 16 flag combinations; `for_pc` has `ctrl-alt-n` and never `ctrl-left`/`ctrl-right`.
  - domain 5: the pair and the stubs, split events' persistence, session byte round-trip, the reader ignoring `splits`.
  - store 1: a user pair's events write the session. The private-tab test also covers the four events, with `from_event` against an empty state.
  - engine 1: flag off, then `Unavailable` "Turn on…"; flag on, then "not built yet", on both surfaces, with no state change.
  - app 5: the menu bar off equals `TODAYS_MENUS`, and on, the seven in order, plus the keys bound only with the flag; the App Menu rows and hints for `Chrome::Mac` and `Chrome::Windows`; the os_copy split help; `layout::plan` gives one page rect; `win_accel` Ctrl+Alt+N and Ctrl+←/→.
- `win_accel` is `#[cfg(any(windows, test))]`, so its tests run on the Mac. They ran here.

## Deviations `[decided-by-agent]`
- **`Plan.pages` is `Pages { first: Rect, second: Option<Rect> }`, not `Vec<Rect>`.** `Plan` is `Copy`, and `ui/window.rs` relies on that (`Planned`). A `Vec` would have meant changes in Stream B's file. `Pages::one(rect)` builds it.
- **The PC arrows are dropped in `pc_accel`, not with a check on `split.focus`.** On a PC, `ctrl-left` and `ctrl-right` are word moves, so no binding may take them. This is data in the keymap, not a `cfg`.
- **`apply` does not call `settle_on_screen()` yet.** It is a no-op. Stream A calls it from the end of `apply`, which owns `state.rs`.
- **`SplitMade` applies at `PAIR_EVEN` (500)**, because the event has no permille, as the plan says.
- **Command outputs:** `split.open`, `focus`, `swap` and `resize` answer `SplitShown { left, right, permille, focused }` (public, from `cmds`). `separate` and `closeBoth` answer `()`. `split.resize`'s `permille` is a `u16`, so a negative or huge value is `BadParams` from serde. Stream A may change any of this in `cmds/split.rs`.
- **App Menu:** the split rows show whenever the flag is on, also with no selected tab (they answer by themselves).
- **Files outside the plan's list, mechanical only:**
  - `split: None` added to `layout::Input` literals in `ui/window.rs` (6), `ui/sidebar.rs`, `ui/pages/newtab.rs` and `page_tools.rs` (2).
  - `app.rs` `every_key_flag_on` (the test helper's flags) gains `split_view`. This is not new code in `app.rs`; the rebind works through `key_flags`.
  - `wiring.rs`: one test `SessionDoc` literal.
  - `cmds/mod.rs` `visible_strip`: `splits: Vec::new()`.
- The plan's counts were right: 129 → 135 commands, 25 → 26 groups, 11 → 12 flags.

## For the streams
- **Stream A:**
  - `Strip` stubs are in `tabs/split.rs`. Keep the names. `BrowserState::on_screen` already reads `settings.flags.split_view`.
  - The four events go through `self.strip` (the strip on screen) in `state.rs` `apply`.
  - The reader in `session.rs` drops `splits` today, and its test `the_reader_ignores_splits_for_now_and_keeps_both_tabs` says "for now": rewrite it when you read pairs.
  - `split_commands_are_unavailable_until_the_flag_is_on_and_then_not_built_yet` in `tests/cmds.rs` must change when the bodies land.
  - `CANT_SPLIT_MESSAGE` and `NO_SPLIT_MESSAGE` are exported from `cmds`.
- **Stream B:**
  - `layout::Input.split` is read by nothing. `Plan.pages` is `Pages::one(page)` everywhere; fill `second`, or have `split_view::panes` replace it.
  - `ui/window.rs:1117` passes `split: None`. Feed it the pair's permille there.
- **Stream C:** nothing in Task 0 touches `emblem-sys-win`. See the `windows-status.md` entry.

## Still open
- All split behaviour: Streams A, B and C.
- The Mac real-app drive and the Windows checklist (plan, Verification 2 and 3) run after the streams merge.
