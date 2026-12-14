# Split view (#28) — Top/bottom split (`SplitAxis`, `split.rotate`)

Date: 2026-12-15
Branch: `split/rotate` (base: `feat/split-view`)

## What changed

1. **Domain & Session (`crates/emblem-domain`, `crates/emblem-store`)**
   - Added `SplitAxis { Columns, Rows }` (`#[default]` `Columns`, `#[serde(rename_all = "lowercase")]`) and `pub axis: SplitAxis` on `TabPair`.
   - Added `Strip::make_pair_with_axis`, `Strip::rotate_pair`, and preserved `axis` in `Strip::swap_pair`.
   - Added `Event::SplitRotated { tab: TabId }` (persisted in session via `Persisted::from_event`).
   - Added `#[serde(default, skip_serializing_if = "is_columns")] pub axis: SplitAxis` to `SessionPair`: omitted when `Columns` (old documents stay byte-identical), written as `"axis":"rows"` when `Rows` (older builds ignore the unknown field and keep both tabs).
   - Added session round-trip tests in `crates/emblem-domain/src/session.rs` for `Columns` (no `"axis"` key), `Rows` (`"axis":"rows"` round-trip), and unknown axis fallback.

2. **Engine (`crates/emblem-engine`)**
   - Added `split.rotate {}` (`SplitRotate`, `Surfaces::UI | SCRIPT`, behind `split_view`).
   - Added `#[serde(default, skip_serializing_if = "is_columns")] pub axis: SplitAxis` to `SplitShown` and preserved `pair.axis` across `split.swap` and `split.resize`.
   - Updated command count 136 → 137 (`crates/emblem-engine/tests/cmds.rs`, `apps/emblem-bench/src/main.rs`).
   - Added engine test `split_rotate_flips_axis_keeps_pages_and_round_trips_through_session` in `crates/emblem-engine/tests/split.rs`.

3. **Menus & Toolbar (`apps/emblem/src/menu.rs`, `win_menu.rs`, `toolbar.rs`, `icons.rs`)**
   - Added `"Rotate Split"` (`split.rotate`) to the **Tabs** menu on macOS and Windows (next to `"Swap Pages"`).
   - Added `Icon::RotateSplit` (`assets/icons/rotate_split.svg`) and a toolbar button next to Swap (`SPLIT_BUTTONS_W` updated for 3 buttons, toolbar tests updated).

4. **Stacked Geometry, Divider & Sidebar Indicator (`split_view.rs`, `layout.rs`, `page_slot.rs`, `tab_row.rs`, `sidebar.rs`)**
   - `split_view::panes(bounds, permille, axis, focused)` stacks panes vertically for `Rows` with a horizontal `GAP` divider and a `MARKER_H` band above each pane, filling `bounds` exactly on both macOS and Windows.
   - `page_slot.rs`: `DividerHold` tracks both width and height; `split_panes` switches between `flex_row()` (`Columns`) and `flex_col()` (`Rows`); `divider` and `drag_layer` switch cursor (`ResizeLeftRight` ↔ `ResizeUpDown`), grip orientation, and drag axis (`x` ↔ `y`).
   - `tab_row.rs`: sidebar pair row separator shows a vertical bar (`1×14`) for `Columns` and a horizontal bar (`10×1.5`) for `Rows`.
   - Added geometry tests for both axes in `apps/emblem/src/ui/split_view.rs`.

## Mac & Windows

- Shared code only, zero new `cfg` attributes, `crates/emblem-sys-win` untouched.
- On both macOS and Windows, **Tabs > Rotate Split** and the toolbar button flip the active split between side-by-side (`Columns`) and top/bottom (`Rows`) with a horizontal resize divider (`ResizeUpDown`, y-drag, double-click to 50/50) and full R1 (two `Active` pages).
