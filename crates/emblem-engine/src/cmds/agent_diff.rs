//! Compact host-side line diff for `agent.snapshot { since }` (ADR-009 Slice 1b).
//!
//! Computes a minimal `- removed` / `+ added` diff between two rendered ARIA snapshot trees,
//! bounded by `max_chars` with an explicit truncation marker. Uses LCS for trees up to
//! `LCS_LINE_LIMIT` lines and falls back to a linear-time line comparison for larger trees so
//! diffing never stalls the main thread.

/// Maximum lines per side for exact O(N*M) LCS diffing; larger snapshots use linear fallback.
const LCS_LINE_LIMIT: usize = 350;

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
}
