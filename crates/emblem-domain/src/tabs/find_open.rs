//! Search Tabs (⌘K, P3e): the open tabs of a strip that match what is typed.

use emblem_primitives::TabId;

use super::Strip;

/// The tabs of `strip` that match `query`, at most `cap`, most recently used first: every tab but
/// the selected one and blank ones, whose label or pretty address holds `query` (any case).
///
/// Stream B fills this in; the skeleton answers no tab.
pub fn find_open(strip: &Strip, query: &str, cap: usize) -> Vec<TabId> {
    let _ = (strip, query, cap);
    Vec::new()
}
