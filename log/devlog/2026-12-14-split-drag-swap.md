# Split view (#28) — Drag-half-to-swap in sidebar pair rows

Date: 2026-12-14
Branch: `split/next` (base: `feat/split-view`)

## What changed

1. **`split.swap {tab?}` (`crates/emblem-engine/src/cmds/split.rs`)**
   - Added `SwapParams { #[serde(default)] pub tab: Option<TabId> }` (matching `SeparateParams`) so the sidebar pair row can swap a pair whether it is currently on screen or not.
   - When `tab` is `Some(id)`: resolves through `target(ctx, Some(id))` (preserving R4 script visibility), checks `strip.pair_of(page.id)`, and emits `Event::SplitSwapped`.
   - `[decided-by-agent]` For `SplitShown.focused` when `tab` is provided: keeps `strip.selected` when the pair is on screen (even if `tab` named the unfocused half), and falls back to `page.id` when the pair is off screen; `strip.selected` itself never moves.
   - Added engine test `a_pair_row_swaps_its_own_pair_on_screen_or_not` in `crates/emblem-engine/tests/split.rs`.

2. **Pure drop rules (`apps/emblem/src/ui/split_view.rs`)**
   - Added `pair_half_drop_command(strip, dragged, target_half, onto)`:
     - Partner half dropped on this half → `split.swap { tab: target_half.0 }`.
     - Same half dropped on itself → `None`.
     - Any unrelated tab or pair dropped on either half → delegates to `drop_command` (lands beside the pair, never between its pages).
   - Updated `drop_command` to normalise `dragged` to `pair.left` whenever `dragged` is either half of a pair, so dragging the right half onto another row moves the whole pair identically to dragging the left half (both up and down).
   - Added pure unit test `dragging_one_half_of_a_pair_row_onto_the_other_swaps_the_pair` and right-half reorder assertions in `a_drop_is_one_tab_move`.

3. **Sidebar pair row & plain tab row drag & drop (`apps/emblem/src/ui/tab_row.rs`)**
   - Each `pair_half` now starts a `DraggedTab` drag for its own page, highlights on `.drag_over` when its partner is dragged over it, and handles `.on_drop` through `guard_hook` (stopping propagation so the outer `pair_tab` drop handler never double-fires).
   - `pair_tab`'s `.drag_over` skips tinting the whole row when dragging one of its own halves so only the opposite half highlights during an in-row swap.
   - Routed the plain tab row's `.on_drop` through `split_view::drop_command(&strip, d.id, Row::Tab(index))` (same path as `pair_tab`) so dragging a pair's right half onto a plain row above the pair normalises to `pair.left` and lands `[A, L, R, B]` instead of one row too high.
   - Updated `every_hook_of_the_rows_and_the_sidebar_is_guarded` drag bound from 2 to 3 in `tab_row.rs` (tab row, split pair row, split pair half).

## Mac & Windows

- All changes are in shared crates (`emblem-engine`, `apps/emblem/src/ui`), with zero new `cfg` attributes and no edits to `crates/emblem-sys-win`.
- On both macOS and Windows, dragging one half of a sidebar pair row onto the other half swaps the pair (`split.swap {tab}`), dragging either half onto another row moves the whole pair, and dropping an unrelated tab onto either half lands beside the pair.
