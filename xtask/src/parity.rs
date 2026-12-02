//! `parity`: every place the shared code branches on the operating system is written down.
//!
//! Emblem is one GPUI app on two page engines (WKWebView on macOS, WebView2 on Windows). What the
//! two do differently must be a decision somebody wrote down, not an accident (the owner's rule of
//! 2026-12-02, `docs/emblem/parity-mac-windows.md`). This gate keeps that list honest:
//!
//! - It counts, per source file of the shared code (`apps/` and `crates/`, except the four platform
//!   crates, which are the OS-specific side by definition), the places that branch on the OS: a
//!   `cfg(..)` or `cfg!(..)` whose condition names `windows`, `unix` or `target_os`. Comments and
//!   strings do not count (the lexer sets them aside).
//! - `docs/emblem/parity-sites.txt` has one row per such file: its path, its count, and the ids
//!   (`D-01`, `G-03`, `B-02`) of the registry entries in `docs/emblem/parity-mac-windows.md` that
//!   say what each OS does there and why.
//!
//! Findings: a file with OS branches and no row; a count that no longer matches (a branch was
//! added or removed: say what it did to the other OS); a row for a file that has none; a row
//! without an id, or with an id the registry does not have; a file listed twice. The gate runs on
//! both OSes in CI, so a Windows change and a Mac change meet the same rule.
//!
//! Limit: a `cfg_attr(windows, ..)` and a branch on a runtime OS name are not seen; the platform
//! crates are not scanned (the registry covers them by hand).

use std::collections::BTreeSet;

use crate::lex::{self, Tok};

/// The table, relative to the repo root.
pub const TABLE: &str = "docs/emblem/parity-sites.txt";
/// The registry, relative to the repo root.
pub const REGISTRY: &str = "docs/emblem/parity-mac-windows.md";

/// The platform crates: not scanned, they are the OS-specific side.
const PLATFORM_CRATES: [&str; 4] = [
    "crates/emblem-sys-mac",
    "crates/emblem-sys-win",
    "crates/emblem-web-wk",
    "crates/emblem-web-wv2",
];

/// Is `path` (relative to the repo root, `/` separators) shared code the gate scans?
pub fn in_scope(path: &str) -> bool {
    (path.starts_with("apps/") || path.starts_with("crates/"))
        && !PLATFORM_CRATES
            .iter()
            .any(|c| path.strip_prefix(c).is_some_and(|r| r.starts_with('/')))
}

/// How many places in `src` branch on the OS: a `cfg` or `cfg!` whose parenthesised condition
/// names `windows`, `unix` or `target_os`.
pub fn count_sites(src: &str) -> usize {
    let toks = lex::lex(src).tokens;
    let ident = |i: usize, name: &str| matches!(toks.get(i).map(|t| &t.tok), Some(Tok::Ident(s)) if s == name);
    let punct =
        |i: usize, c: char| matches!(toks.get(i).map(|t| &t.tok), Some(Tok::Punct(p)) if *p == c);
    let mut n = 0;
    for i in 0..toks.len() {
        if !ident(i, "cfg") {
            continue;
        }
        let open = if punct(i + 1, '!') { i + 2 } else { i + 1 };
        if !punct(open, '(') {
            continue;
        }
        let mut depth = 0_usize;
        let mut names_os = false;
        for t in toks.iter().skip(open) {
            match &t.tok {
                Tok::Punct('(') => depth += 1,
                Tok::Punct(')') => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        break;
                    }
                }
                Tok::Ident(s) if matches!(s.as_str(), "windows" | "unix" | "target_os") => {
                    names_os = true;
                }
                _ => {}
            }
        }
        if names_os {
            n += 1;
        }
    }
    n
}

/// One row of `parity-sites.txt`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub file: String,
    pub count: usize,
    pub ids: Vec<String>,
}

/// Parse the table: blank lines and `#` lines are skipped; a row is `path count id...`.
pub fn parse_table(text: &str) -> Result<Vec<Row>, String> {
    let mut rows = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut parts = line.split_whitespace();
        let (Some(file), Some(count)) = (parts.next(), parts.next()) else {
            return Err(format!("{TABLE}:{}: a row is `path count id...`", n + 1));
        };
        let count: usize = count.parse().map_err(|_| {
            format!(
                "{TABLE}:{}: `{count}` is not a count (a row is `path count id...`)",
                n + 1
            )
        })?;
        rows.push(Row {
            file: file.to_owned(),
            count,
            ids: parts.map(str::to_owned).collect(),
        });
    }
    Ok(rows)
}

/// `D-01`, `G-12`, `B-103`: a letter (D difference by design, G gap, B bug), a dash, 2 or 3 digits.
fn is_id(s: &str) -> bool {
    let mut cs = s.chars();
    let letter = cs.next().is_some_and(|c| matches!(c, 'D' | 'G' | 'B'));
    let dash = cs.next() == Some('-');
    let digits: Vec<char> = cs.collect();
    letter && dash && (2..=3).contains(&digits.len()) && digits.iter().all(char::is_ascii_digit)
}

/// The ids the registry defines: the first cell of every table row of the registry document.
pub fn registry_ids(markdown: &str) -> BTreeSet<String> {
    markdown
        .lines()
        .filter(|l| l.trim_start().starts_with('|'))
        .filter_map(|l| l.trim_start().split('|').nth(1))
        .map(|cell| cell.trim().trim_matches('*').trim().to_owned())
        .filter(|cell| is_id(cell))
        .collect()
}

fn finding(file: &str, problem: &str, fix: &str) -> String {
    format!("verify[parity] FAIL {file}  {problem}\n  fix: {fix}")
}

/// The findings for `files` (path and number of OS branches, every scanned file) against the
/// table `rows` and the registry's `ids`.
pub fn check(files: &[(String, usize)], rows: &[Row], ids: &BTreeSet<String>) -> Vec<String> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for row in rows {
        if !seen.insert(row.file.as_str()) {
            out.push(finding(
                &row.file,
                &format!("is listed twice in {TABLE}"),
                "keep one row",
            ));
            continue;
        }
        let actual = files
            .iter()
            .find(|(f, _)| *f == row.file)
            .map_or(0, |(_, n)| *n);
        if actual == 0 {
            out.push(finding(
                &row.file,
                &format!("is in {TABLE} but has no OS branch (or is gone)"),
                "remove the row, and the registry entry if nothing else uses it",
            ));
            continue;
        }
        if actual != row.count {
            out.push(finding(
                &row.file,
                &format!(
                    "has {actual} place(s) that branch on the OS; {TABLE} says {}",
                    row.count
                ),
                &format!(
                    "a branch was added or removed here: set the count to {actual} and check that \
                     the registry entry says what each OS does now"
                ),
            ));
        }
        if row.ids.is_empty() {
            out.push(finding(
                &row.file,
                &format!("has no registry id in {TABLE}"),
                &format!(
                    "name the entry of {REGISTRY} that explains it: D-xx a difference by design, \
                     G-xx a gap the other OS has, B-xx a bug to fix"
                ),
            ));
        }
        for id in row.ids.iter().filter(|id| !ids.contains(*id)) {
            out.push(finding(
                &row.file,
                &format!("names `{id}`, which {REGISTRY} does not have"),
                "add the entry (what each OS does, and why) or use the id of the one that exists",
            ));
        }
    }
    for (file, n) in files.iter().filter(|(_, n)| *n > 0) {
        if !rows.iter().any(|r| r.file == *file) {
            out.push(finding(
                file,
                &format!("has {n} place(s) that branch on the OS and is not in {TABLE}"),
                &format!(
                    "add the row `{file} {n} <id>` and write what each OS does there, and why, \
                     in {REGISTRY} (what the other OS does is the point: see its rules)"
                ),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(v: &[(&str, usize)]) -> Vec<(String, usize)> {
        v.iter().map(|(f, n)| ((*f).to_owned(), *n)).collect()
    }

    fn ids(v: &[&str]) -> BTreeSet<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn counts_the_cfg_forms_that_name_an_os() {
        assert_eq!(count_sites("#[cfg(windows)]\nfn a() {}"), 1);
        assert_eq!(count_sites("fn a() -> bool { cfg!(windows) }"), 1);
        assert_eq!(count_sites("#[cfg(not(windows))]\nfn a() {}"), 1);
        assert_eq!(count_sites("#[cfg(target_os = \"macos\")]\nfn a() {}"), 1);
        assert_eq!(count_sites("#[cfg(all(test, unix))]\nfn a() {}"), 1);
        assert_eq!(
            count_sites("if cfg!(target_os = \"windows\") { 1 } else { 2 }"),
            1
        );
        // the two arms of one function are two places
        assert_eq!(
            count_sites("#[cfg(windows)]\nfn a() {}\n#[cfg(not(windows))]\nfn a() {}"),
            2
        );
    }

    #[test]
    fn does_not_count_what_names_no_os() {
        assert_eq!(count_sites("#[cfg(test)]\nmod t {}"), 0);
        assert_eq!(count_sites("#[cfg(feature = \"x\")]\nfn a() {}"), 0);
        assert_eq!(count_sites("#[cfg(debug_assertions)]\nfn a() {}"), 0);
        // a comment or a string is not a branch
        assert_eq!(
            count_sites("// cfg!(windows)\n/// #[cfg(unix)]\nfn a() {}"),
            0
        );
        assert_eq!(count_sites("const S: &str = \"cfg!(windows)\";"), 0);
        // a name that merely contains the word
        assert_eq!(count_sites("fn is_windows() -> bool { false }"), 0);
        // a bare `cfg` that is not a call
        assert_eq!(count_sites("let cfg = 1; let windows = 2;"), 0);
        assert_eq!(count_sites(""), 0);
    }

    #[test]
    fn an_unfinished_condition_never_loops() {
        assert_eq!(count_sites("#[cfg(windows"), 1);
        assert_eq!(count_sites("cfg!("), 0);
        assert_eq!(count_sites("cfg"), 0);
    }

    #[test]
    fn the_platform_crates_and_the_tools_are_out_of_scope() {
        assert!(in_scope("apps/emblem/src/ui/window.rs"));
        assert!(in_scope("crates/emblem-engine/src/lib.rs"));
        assert!(in_scope("crates/emblem-store/src/lib.rs"));
        assert!(!in_scope("crates/emblem-sys-win/src/lib.rs"));
        assert!(!in_scope("crates/emblem-sys-mac/tests/window.rs"));
        assert!(!in_scope("crates/emblem-web-wk/src/lib.rs"));
        assert!(!in_scope("crates/emblem-web-wv2/src/lib.rs"));
        // a crate whose name only starts with a platform crate's is shared code
        assert!(in_scope("crates/emblem-sys-win-extra/src/lib.rs"));
        assert!(!in_scope("xtask/src/main.rs"));
        assert!(!in_scope("spikes/p0-host/src/main.rs"));
    }

    #[test]
    fn reads_the_table() {
        let t = "# a comment\n\n\
                 apps/emblem/src/a.rs  3  D-01 G-02\n\
                 crates/x/src/b.rs 1 B-10\n";
        assert_eq!(
            parse_table(t).unwrap(),
            [
                Row {
                    file: "apps/emblem/src/a.rs".into(),
                    count: 3,
                    ids: vec!["D-01".into(), "G-02".into()]
                },
                Row {
                    file: "crates/x/src/b.rs".into(),
                    count: 1,
                    ids: vec!["B-10".into()]
                }
            ]
        );
        assert!(parse_table("a.rs").is_err());
        assert!(parse_table("a.rs three D-01").is_err());
        assert!(parse_table("").unwrap().is_empty());
    }

    #[test]
    fn the_registry_ids_are_the_first_cells_of_its_tables() {
        let md = "# Title\n\
                  | Id | What | Mac | Windows |\n\
                  |---|---|---|---|\n\
                  | D-01 | Sidebar header | a | b |\n\
                  | **G-02** | Shield | a | b |\n\
                  | B-103 | Text | a | b |\n\
                  | D-1 | too short | a | b |\n\
                  | X-01 | wrong letter | a | b |\n\
                  | Feature | Mac | Windows |\n\
                  prose mentioning D-09 outside a table\n";
        assert_eq!(registry_ids(md), ids(&["B-103", "D-01", "G-02"]));
    }

    #[test]
    fn a_clean_tree_has_no_findings() {
        let f = files(&[("a.rs", 2), ("b.rs", 0)]);
        let r = [Row {
            file: "a.rs".into(),
            count: 2,
            ids: vec!["D-01".into()],
        }];
        assert!(check(&f, &r, &ids(&["D-01"])).is_empty());
    }

    #[test]
    fn a_new_branch_in_an_unlisted_file_is_found_with_the_row_to_add() {
        let out = check(&files(&[("a.rs", 2)]), &[], &ids(&[]));
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("a.rs"), "{out:?}");
        assert!(out[0].contains("2 place(s)"), "{out:?}");
        assert!(out[0].contains("`a.rs 2 <id>`"), "{out:?}");
    }

    #[test]
    fn a_changed_count_is_found() {
        let r = [Row {
            file: "a.rs".into(),
            count: 2,
            ids: vec!["D-01".into()],
        }];
        let out = check(&files(&[("a.rs", 3)]), &r, &ids(&["D-01"]));
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("has 3 place(s)"), "{out:?}");
        assert!(out[0].contains("says 2"), "{out:?}");
        // fewer is a change too: a removed branch may leave a registry entry that is no longer true
        let out = check(&files(&[("a.rs", 1)]), &r, &ids(&["D-01"]));
        assert_eq!(out.len(), 1);
    }

    #[test]
    fn a_row_for_a_file_without_branches_is_found() {
        let r = [
            Row {
                file: "gone.rs".into(),
                count: 1,
                ids: vec!["D-01".into()],
            },
            Row {
                file: "none.rs".into(),
                count: 1,
                ids: vec!["D-01".into()],
            },
        ];
        let out = check(&files(&[("none.rs", 0)]), &r, &ids(&["D-01"]));
        assert_eq!(out.len(), 2);
        assert!(out.iter().all(|o| o.contains("no OS branch")), "{out:?}");
    }

    #[test]
    fn a_row_needs_an_id_that_the_registry_has() {
        let none = [Row {
            file: "a.rs".into(),
            count: 1,
            ids: vec![],
        }];
        let out = check(&files(&[("a.rs", 1)]), &none, &ids(&["D-01"]));
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("no registry id"), "{out:?}");
        let unknown = [Row {
            file: "a.rs".into(),
            count: 1,
            ids: vec!["D-01".into(), "D-77".into()],
        }];
        let out = check(&files(&[("a.rs", 1)]), &unknown, &ids(&["D-01"]));
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("`D-77`"), "{out:?}");
    }

    #[test]
    fn a_file_listed_twice_is_found() {
        let row = Row {
            file: "a.rs".into(),
            count: 1,
            ids: vec!["D-01".into()],
        };
        let out = check(&files(&[("a.rs", 1)]), &[row.clone(), row], &ids(&["D-01"]));
        assert_eq!(out.len(), 1);
        assert!(out[0].contains("listed twice"), "{out:?}");
    }
}
