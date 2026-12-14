# Split view (#28) — Drag a tab onto another tab's row to make a split (`split.join`)

Date: 2026-12-14
Branch: `split/join` (base: `feat/split-view`)

## What changed

1. **New engine command `split.join {tab, with, side: "left"|"right"}` (`crates/emblem-engine/src/cmds/split.rs`)**
   - Added `JoinSide { Left, Right }` (`#[serde(rename_all = "lowercase")]`), `JoinParams { tab, with, side }`, and `SplitJoin` (`Surfaces::UI | SCRIPT`, gated by `split_on`).
   - Enforces the same rules as `split.open {tab}`: refuses self, pinned, internal, reader, and mixed private/normal tabs with `CANT_SPLIT_MESSAGE` (`"This tab can't be split."`).
   - Leaves any existing pair on `tab` (and `with`, if different) first, moves `tab` adjacent to `with` on the requested side, pairs `(left, right)`, selects `tab`, and wakes both pages.
   - Updated command count from 135 to 136 across `crates/emblem-engine/tests/cmds.rs` (`EXPECTED`, `split_commands_are_unavailable_until_the_flag_is_on`), `apps/emblem-bench/src/main.rs` (`HELP`), and `apps/emblem/src/menu.rs` (`NOT_IN_THE_MENUS`).
   - Added engine tests `split_join_pairs_on_either_side_from_either_direction_and_leaves_old_pairs` and `split_join_refuses_self_pinned_internal_reader_and_mixed_privacy` in `crates/emblem-engine/tests/split.rs`.

2. **Pure drop-zone rules (`apps/emblem/src/ui/split_view.rs`)**
   - Added `ROW_EDGE_BAND = 0.25`, `edge_band_height(row_height)`, `RowDropZone { ReorderAbove, JoinLeft, JoinRight, ReorderBelow }`, `can_join(strip, dragged, target)` (mirroring `split.join`'s rules), and `tab_row_drop_command(strip, split_on, dragged, whole_pair, target, index, zone)`.
   - Top/bottom 25% of a sidebar plain tab row reorder (`tab.move` via `drop_command`); middle 50% joins on the left or right half (`split.join {tab, with, side}`) only when `split_view` is on, `!whole_pair`, and `can_join` holds; otherwise falls back to `drop_command` (reorder) and never tints the left/right halves.
   - Added pure unit test `sidebar_tab_row_drop_zones_split_in_the_middle_and_reorder_at_the_edges` covering joinable tabs, whole-pair vs single-half drags, and unjoinable tabs (pinned, internal, reader, private/normal mix).

3. **Sidebar drag-to-split zones and visual cues (`apps/emblem/src/ui/tab_row.rs`, `apps/emblem/src/ui/sidebar.rs`)**
   - Added `whole_pair: bool` to `DraggedTab` (`true` on `pair_tab`, `false` on `pair_half` and plain `tab`).
   - `[decided-by-agent]` Added `Place::split_drop`, enabled in `sidebar::list_row` only for unpinned `Look::Side` plain rows when `split_view` is on and `cx.has_active_drag()` is true. Because the overlay is mounted only while a drag is in flight, normal clicks, hover, close button, and starting a drag are untouched.
   - `split_drop_zones` lays 3 vertical bands (`25%` / `50%` split left+right / `25%`) over the row: edge bands show a 2px accent reorder line (`border_t_2` / `border_b_2`) on drag-over; middle left/right halves tint with `hover` + a 1px accent outline only when `!d.whole_pair && can_join(...)`; every `.on_drop` goes through `guard_hook` with `cx.stop_propagation()`.
   - Dropping onto a pair row keeps its existing rule (reorder beside the pair, never a third page).

## Mac & Windows

- Shared code only (`emblem-engine`, `apps/emblem/src/ui`, `apps/emblem-bench`), zero new `cfg` attributes, `crates/emblem-sys-win` untouched.
- On both macOS and Windows, dragging a tab onto the middle band of another unpinned sidebar tab row (with `split_view` on) highlights the left or right half and joins them into a split pair; dragging to the top/bottom 25% shows a reorder line and moves the tab as before.
