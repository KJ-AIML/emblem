# Split view (#28) — Keep New Tab text per pane & Focus Top/Bottom labels for Rows

Date: 2026-12-15
Branch: `split/newtab-text` (base: `feat/split-view`)

## What changed

1. **Preserve New Tab typed text per pane (`field_text.rs`, `text_input.rs`, `pages/newtab.rs`, `page_slot.rs`, `window.rs`)**
   - Added `FieldText::at_end(text)` and `TextInput::set_text(text, cx)` so a restored draft places the caret at the end without selecting all text.
   - Added pure `newtab::Drafts` (`DraftHold = Rc<RefCell<Drafts>>`), owned by `WindowView` (memory-only, never persisted to disk, R4-safe for private tabs) and passed through `SplitSlot` → `NewTabSlot` → `NewTabPage`.
   - `NewTabPage::typed` saves the current blank tab's typed text; `NewTabPage::submit` clears it; `NewTabPage::sync` prunes closed/navigated tabs and restores the focused blank tab's draft (surviving both switching to a web page pane — which drops `NewTabPage` — and switching to another blank tab pane).
   - Added pure unit test `drafts_keep_text_per_blank_tab_and_prune_navigated_or_closed_tabs` in `apps/emblem/src/ui/pages/newtab.rs`.

2. **"Focus Top Page" / "Focus Bottom Page" wording for `Rows` splits (`menu.rs`, `win_menu.rs`)**
   - Added `MenuModel::split_rows: bool` (`state.shown_pair().is_some_and(|p| p.axis == SplitAxis::Rows)`), so the macOS menu bar rebuilds automatically when rotating between `Columns` and `Rows` or switching to/from a `Rows` pair.
   - Added shared `menu::split_focus_labels(rows)` used by both `menu::split_items` (macOS menu bar) and `win_menu::split_rows` (Windows App Menu), wording the two focus items `"Focus Top Page"` / `"Focus Bottom Page"` when `Rows` is on screen and `"Focus Left Page"` / `"Focus Right Page"` otherwise, keeping the same `split.focus` commands and shortcuts.
   - Added macOS and Windows menu tests for `Rows` wording in `apps/emblem/src/menu.rs` and `apps/emblem/src/ui/win_menu.rs`.

## Mac & Windows

- Shared code only, zero new `cfg` attributes, `crates/emblem-sys-win` untouched.
- On both macOS and Windows, text typed into a New Tab page in one pane is preserved when focus moves to the other pane and returns, and a `Rows` (top/bottom) split words the Tabs / App Menu focus items `"Focus Top Page"` / `"Focus Bottom Page"`.
