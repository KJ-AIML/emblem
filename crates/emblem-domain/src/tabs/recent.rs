//! The recent-tab switcher (⌃Tab, P3e): the ring of a strip's tabs in use order.

use emblem_primitives::TabId;

use super::Strip;

/// The ring the switcher steps through, at most `cap`: the selected tab first, then the others by
/// `last_used`, newest first, ties in strip order.
///
/// Stream C fills this in; the skeleton answers no tab.
pub fn recent_ring(strip: &Strip, cap: usize) -> Vec<TabId> {
    let _ = (strip, cap);
    Vec::new()
}
