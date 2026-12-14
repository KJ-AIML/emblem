//! Compact host-side line diff and bounded snapshot cache for `agent.snapshot { since }` (ADR-009
//! Slice 1b, R1).
//!
//! Computes a minimal `- removed` / `+ added` diff between two rendered ARIA snapshot trees,
//! bounded by `max_chars` with an explicit truncation marker. Uses LCS for trees up to
//! `LCS_LINE_LIMIT` lines and falls back to a linear-time line comparison for larger trees so
//! diffing never stalls the main thread.
//!
//! `SnapshotCache` bounds retained snapshot trees by count AND bytes (R1): at most
//! `MAX_SNAPSHOTS_PER_TAB` (8) and `MAX_SNAPSHOT_BYTES_PER_TAB` (512 KiB) per tab, and at most
//! `MAX_SNAPSHOT_BYTES_TOTAL` (8 MiB) across the whole engine (dropping the least-recently-used
//! tab's ring first).

use std::collections::{BTreeMap, VecDeque};

use emblem_primitives::TabId;

/// Maximum lines per side for exact O(N*M) LCS diffing; larger snapshots use linear fallback.
const LCS_LINE_LIMIT: usize = 350;

/// Maximum recent snapshots retained per tab.
pub const MAX_SNAPSHOTS_PER_TAB: usize = 8;

/// Maximum total UTF-8 bytes retained per tab (512 KiB, R1).
pub const MAX_SNAPSHOT_BYTES_PER_TAB: usize = 512 * 1024;

/// Maximum total UTF-8 bytes retained across all tabs in the engine (8 MiB, R1).
pub const MAX_SNAPSHOT_BYTES_TOTAL: usize = 8 * 1024 * 1024;

#[derive(Debug, Default)]
struct TabRing {
    entries: VecDeque<(String, String)>,
    bytes: usize,
    last_touch: u64,
}

impl TabRing {
    fn entry_bytes(id: &str, tree: &str) -> usize {
        id.len().saturating_add(tree.len())
    }

    fn pop_oldest(&mut self) -> usize {
        if let Some((id, tree)) = self.entries.pop_front() {
            let b = Self::entry_bytes(&id, &tree);
            self.bytes = self.bytes.saturating_sub(b);
            b
        } else {
            0
        }
    }
}

/// Bounded per-tab snapshot cache for `agent.snapshot { since }` (R1).
#[derive(Debug, Default)]
pub struct SnapshotCache {
    tabs: BTreeMap<TabId, TabRing>,
    total_bytes: usize,
    touch_seq: u64,
}

impl SnapshotCache {
    /// Looks up a previously saved snapshot tree for `tab`.
    pub fn get(&self, tab: TabId, snapshot_id: &str) -> Option<&str> {
        self.tabs
            .get(&tab)?
            .entries
            .iter()
            .find(|(id, _)| id == snapshot_id)
            .map(|(_, tree)| tree.as_str())
    }

    /// Returns the most recently saved snapshot tree for `tab` (used by `agent.act` diffs).
    pub fn latest(&self, tab: TabId) -> Option<&str> {
        self.tabs
            .get(&tab)?
            .entries
            .back()
            .map(|(_, tree)| tree.as_str())
    }

    /// Inserts `(snapshot_id, tree)` for `tab`, enforcing the per-tab count cap (8), per-tab byte
    /// budget (512 KiB), and engine-wide byte budget (8 MiB, dropping the oldest tab's ring).
    pub fn insert(&mut self, tab: TabId, snapshot_id: String, tree: String) {
        let size = TabRing::entry_bytes(&snapshot_id, &tree);
        if size > MAX_SNAPSHOT_BYTES_PER_TAB {
            // A single entry larger than the per-tab budget cannot fit; evict the tab's stale
            // ring so the budget invariant always holds.
            self.remove_tab(tab);
            return;
        }

        self.touch_seq = self.touch_seq.saturating_add(1);
        let touch = self.touch_seq;

        let ring = self.tabs.entry(tab).or_default();
        ring.last_touch = touch;

        // Enforce per-tab count and byte caps before pushing.
        while ring.entries.len() >= MAX_SNAPSHOTS_PER_TAB
            || ring.bytes.saturating_add(size) > MAX_SNAPSHOT_BYTES_PER_TAB
        {
            let freed = ring.pop_oldest();
            self.total_bytes = self.total_bytes.saturating_sub(freed);
            if freed == 0 {
                break;
            }
        }

        ring.entries.push_back((snapshot_id, tree));
        ring.bytes = ring.bytes.saturating_add(size);
        self.total_bytes = self.total_bytes.saturating_add(size);

        // Enforce engine-wide 8 MiB cap by dropping the oldest (least-recently-used) other tab's
        // ring until within budget.
        while self.total_bytes > MAX_SNAPSHOT_BYTES_TOTAL {
            let oldest = self
                .tabs
                .iter()
                .filter(|(t, _)| **t != tab)
                .min_by_key(|(_, r)| r.last_touch)
                .map(|(t, _)| *t);
            let Some(victim) = oldest else {
                break;
            };
            self.remove_tab(victim);
        }
    }

    /// Drops all cached snapshots for `tab` (on close, navigation, or crash).
    pub fn remove_tab(&mut self, tab: TabId) {
        if let Some(ring) = self.tabs.remove(&tab) {
            self.total_bytes = self.total_bytes.saturating_sub(ring.bytes);
        }
    }

    /// Drops all cached snapshots across all tabs (on profile switch).
    pub fn clear(&mut self) {
        self.tabs.clear();
        self.total_bytes = 0;
    }

    /// Current total bytes retained across all tabs (for tests and invariants).
    pub fn total_bytes(&self) -> usize {
        self.total_bytes
    }

    /// Current bytes retained for `tab`.
    pub fn tab_bytes(&self, tab: TabId) -> usize {
        self.tabs.get(&tab).map_or(0, |r| r.bytes)
    }
}

/// Diffs `prev` and `curr` snapshot trees.
/// Returns `(diff_text, changed, truncated)`.
pub fn diff_trees(prev: &str, curr: &str, max_chars: usize) -> (String, bool, bool) {
    if prev == curr {
        return ("(no changes)".to_owned(), false, false);
    }

    let a: Vec<&str> = if prev.is_empty() {
        Vec::new()
    } else {
        prev.lines().collect()
    };
    let b: Vec<&str> = if curr.is_empty() {
        Vec::new()
    } else {
        curr.lines().collect()
    };

    let raw_lines = if a.len() <= LCS_LINE_LIMIT && b.len() <= LCS_LINE_LIMIT {
        diff_lcs(&a, &b)
    } else {
        diff_linear(&a, &b)
    };

    if raw_lines.is_empty() {
        return ("(no changes)".to_owned(), false, false);
    }

    let mut out = String::new();
    let mut chars = 0usize;
    let mut truncated = false;
    for line in raw_lines {
        let extra = usize::from(!out.is_empty()) + line.chars().count();
        if chars + extra > max_chars {
            truncated = true;
            break;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&line);
        chars += extra;
    }

    if truncated {
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(&format!(
            "... [truncated at {max_chars} chars; pass ref_id or a higher max_chars to inspect more]"
        ));
    }

    (out, true, truncated)
}

fn diff_lcs(a: &[&str], b: &[&str]) -> Vec<String> {
    let n = a.len();
    let m = b.len();
    let mut dp = vec![vec![0u32; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            dp[i][j] = if a[i] == b[j] {
                dp[i + 1][j + 1].saturating_add(1)
            } else {
                dp[i + 1][j].max(dp[i][j + 1])
            };
        }
    }

    let mut out = Vec::new();
    let (mut i, mut j) = (0usize, 0usize);
    while i < n && j < m {
        if a[i] == b[j] {
            i += 1;
            j += 1;
        } else if dp[i + 1][j] >= dp[i][j + 1] {
            out.push(format!("- {}", a[i]));
            i += 1;
        } else {
            out.push(format!("+ {}", b[j]));
            j += 1;
        }
    }
    while i < n {
        out.push(format!("- {}", a[i]));
        i += 1;
    }
    while j < m {
        out.push(format!("+ {}", b[j]));
        j += 1;
    }
    out
}

fn diff_linear(a: &[&str], b: &[&str]) -> Vec<String> {
    use std::collections::HashMap;
    let mut counts: HashMap<&str, isize> = HashMap::new();
    for line in a {
        *counts.entry(line).or_insert(0) -= 1;
    }
    for line in b {
        *counts.entry(line).or_insert(0) += 1;
    }

    let mut out = Vec::new();
    let mut rem_budget = counts.clone();
    for line in a {
        if let Some(c) = rem_budget.get_mut(line)
            && *c < 0
        {
            out.push(format!("- {line}"));
            *c += 1;
        }
    }
    let mut add_budget = counts;
    for line in b {
        if let Some(c) = add_budget.get_mut(line)
            && *c > 0
        {
            out.push(format!("+ {line}"));
            *c -= 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn identical_trees_report_no_changes() {
        let t = "- heading \"Hi\" [level=1]\n- button \"Go\" [ref=e1]";
        let (diff, changed, truncated) = diff_trees(t, t, 1000);
        assert_eq!(diff, "(no changes)");
        assert!(!changed);
        assert!(!truncated);
    }

    #[test]
    fn lcs_reports_added_and_removed_lines_compactly() {
        let prev =
            "- heading \"Cart\" [level=1]\n- button \"Add\" [ref=e1]\n- button \"Old\" [ref=e2]";
        let curr = "- heading \"Cart\" [level=1]\n- button \"Add\" [ref=e1]\n- button \"Checkout\" [ref=e3]";
        let (diff, changed, truncated) = diff_trees(prev, curr, 1000);
        assert!(changed);
        assert!(!truncated);
        assert_eq!(
            diff,
            "- - button \"Old\" [ref=e2]\n+ - button \"Checkout\" [ref=e3]"
        );
    }

    #[test]
    fn diff_respects_max_chars_and_emits_marker() {
        let prev = "";
        let curr = (1..=30)
            .map(|i| format!("- button \"Item {i}\" [ref=e{i}]"))
            .collect::<Vec<_>>()
            .join("\n");
        let (diff, changed, truncated) = diff_trees(prev, &curr, 120);
        assert!(changed);
        assert!(truncated);
        assert!(diff.contains("truncated at 120 chars"));
    }

    #[test]
    fn large_tree_uses_linear_fallback() {
        let prev = (1..=400)
            .map(|i| format!("- button \"Row {i}\" [ref=e{i}]"))
            .collect::<Vec<_>>()
            .join("\n");
        let curr = prev.replace("Row 200", "Row 200 updated");
        let (diff, changed, truncated) = diff_trees(&prev, &curr, 5000);
        assert!(changed);
        assert!(!truncated);
        assert!(diff.contains("- - button \"Row 200\" [ref=e200]"));
        assert!(diff.contains("+ - button \"Row 200 updated\" [ref=e200]"));
    }

    #[test]
    fn per_tab_byte_cap_evicts_oldest_entries_at_512_kib() {
        let mut cache = SnapshotCache::default();
        let tab = TabId(1);
        // Each entry is ~200 KiB: 2 fit (400 KiB <= 512 KiB), 3rd evicts s1.
        let chunk = "x".repeat(200 * 1024);
        cache.insert(tab, "s1".to_owned(), chunk.clone());
        cache.insert(tab, "s2".to_owned(), chunk.clone());
        assert!(cache.get(tab, "s1").is_some());
        assert!(cache.get(tab, "s2").is_some());
        assert!(cache.tab_bytes(tab) <= MAX_SNAPSHOT_BYTES_PER_TAB);

        cache.insert(tab, "s3".to_owned(), chunk);
        assert!(cache.get(tab, "s1").is_none());
        assert!(cache.get(tab, "s2").is_some());
        assert!(cache.get(tab, "s3").is_some());
        assert!(cache.tab_bytes(tab) <= MAX_SNAPSHOT_BYTES_PER_TAB);
        assert_eq!(cache.total_bytes(), cache.tab_bytes(tab));
    }

    #[test]
    fn engine_wide_byte_cap_drops_oldest_tab_ring_at_8_mib() {
        let mut cache = SnapshotCache::default();
        // Fill 16 tabs with 500 KiB each (~8,000 KiB <= 8,192 KiB).
        let big = "y".repeat(500 * 1024);
        for i in 1..=16u64 {
            cache.insert(TabId(i), format!("s{i}"), big.clone());
        }
        assert!(cache.total_bytes() <= MAX_SNAPSHOT_BYTES_TOTAL);
        assert!(cache.get(TabId(1), "s1").is_some());
        assert!(cache.get(TabId(16), "s16").is_some());

        // 17th tab pushes past 8 MiB: oldest tab (TabId(1)) is dropped.
        cache.insert(TabId(17), "s17".to_owned(), big);
        assert!(cache.total_bytes() <= MAX_SNAPSHOT_BYTES_TOTAL);
        assert!(cache.get(TabId(1), "s1").is_none());
        assert_eq!(cache.tab_bytes(TabId(1)), 0);
        assert!(cache.get(TabId(2), "s2").is_some());
        assert!(cache.get(TabId(17), "s17").is_some());
    }
}
