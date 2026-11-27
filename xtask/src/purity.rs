//! `purity`: L0-L2 (`emblem-primitives`, `emblem-blueprint`, `emblem-domain`) are pure, and the
//! engine's commands do no I/O (`check_commands`: no `FORBIDDEN_STD` path, and of `emblem_store`
//! they name only `Persisted` and `Record`).
//!
//! Their sources use no `std::fs`, `std::net`, `std::process`, `std::thread`,
//! `std::time::SystemTime` / `Instant`, and no `tokio`, `redb`, `gpui` or `objc2*` (AGENTS.md,
//! ADR-001 "Crate tree"). The `layers` gate keeps the heavy crates out of their manifests; this
//! gate keeps the standard-library effects out of their code.
//!
//! It is a token scan (`lex`), not a type check. What it sees:
//! - every path that starts at `std`, with `use` trees expanded (`use std::{fs, time::Instant};`
//!   reads as `std::fs` and `std::time::Instant`), `self`, `as` renames and globs
//!   (`use std::time::*;` is flagged because it brings `Instant` in);
//! - `tokio`, `redb`, `gpui` and `objc2*` where they start a path (`use tokio::...`,
//!   `#[tokio::main]`, `redb::Database`);
//! - `Instant::now` and `SystemTime::now` by name, which catches `use std::time;` followed by
//!   `time::Instant::now()`.
//!
//! What it does not see: a re-export of a forbidden item through another crate, a path built by a
//! macro, `use std as s;`. Comments and strings are ignored. Only `src/` of the three crates is
//! scanned, inline `#[cfg(test)]` modules included (a test that needs the filesystem goes under
//! `tests/`).

use std::path::{Path, PathBuf};

use crate::layers::{self, Class};
use crate::lex::{Tok, Token, lex};

/// Standard-library paths that L0-L2 may not use: `(path, why)`. A path forbids everything below
/// it (`std::fs` forbids `std::fs::File`). Data rows with a reason, never an `if` in code.
const FORBIDDEN_STD: &[(&[&str], &str)] = &[
    (
        &["std", "fs"],
        "no filesystem in L0-L2: the store (L3) and the engine's ports do I/O",
    ),
    (
        &["std", "net"],
        "no sockets in L0-L2: only emblem-net opens a connection (R2)",
    ),
    (&["std", "process"], "no child processes in L0-L2"),
    (
        &["std", "thread"],
        "no threads in L0-L2: the engine owns concurrency",
    ),
    (
        &["std", "time", "SystemTime"],
        "no wall clock in L0-L2: take a Clock (emblem-primitives) as a parameter",
    ),
    (
        &["std", "time", "Instant"],
        "no monotonic clock in L0-L2: take a Clock (emblem-primitives) as a parameter",
    ),
];

/// Crates that L0-L2 may not name (`*` ends a prefix, as in `layers::RESTRICTED`).
const FORBIDDEN_CRATES: &[(&str, &str)] = &[
    ("tokio", "L0-L2 are sync: no async runtime"),
    ("redb", "L0-L2 know no storage: only emblem-store uses redb"),
    (
        "gpui",
        "L0-L2 know no UI: only apps/emblem and emblem-sys-mac use gpui",
    ),
    (
        "objc2*",
        "L0-L2 know no OS: only the two unsafe crates use objc2",
    ),
    (
        "windows*",
        "L0-L2 know no OS: only the Windows platform crates use windows*",
    ),
    (
        "webview2*",
        "L0-L2 know no OS: only emblem-web-wv2 uses webview2*",
    ),
];

/// `Type::now` calls that are a clock read whatever way the type was imported.
const CLOCK_TYPES: &[&str] = &["Instant", "SystemTime"];

const CLOCK_NOW_FIX: &str = "no clock in L0-L2: take a Clock (emblem-primitives) as a parameter";

/// Is `name` one of the pure crates (L0-L2)? Derived from `layers::TABLE`.
pub fn is_pure_crate(name: &str) -> bool {
    matches!(layers::classify(name), Some(Class::Layer(0..=2)))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Violation {
    /// The file, relative to the repo root.
    pub file: PathBuf,
    pub line: usize,
    /// The forbidden path as written (`std::fs::File`, `tokio`, `Instant::now`).
    pub what: String,
    /// Where it is not allowed: `PURE_SCOPE` or `COMMANDS_SCOPE`.
    pub scope: &'static str,
    pub fix: &'static str,
}

/// The scope of the L0-L2 scan (`check`).
const PURE_SCOPE: &str = "not allowed in L0-L2 (pure crates)";
/// The scope of the engine commands' scan (`check_commands`).
const COMMANDS_SCOPE: &str = "not allowed in emblem-engine commands (commands do no I/O)";

impl Violation {
    pub fn render(&self) -> String {
        format!(
            "verify[purity] FAIL {}:{}  {}: {}\n  fix: {}",
            crate::slashes(&self.file.display().to_string()),
            self.line,
            self.what,
            self.scope,
            self.fix
        )
    }
}

/// Scan the given sources (all of them pure-crate sources; the caller picks the files).
pub fn check(files: &[(PathBuf, String)]) -> Vec<Violation> {
    files
        .iter()
        .flat_map(|(path, src)| scan(path, &lex(src).tokens))
        .collect()
}

/// Where the engine's commands live (AGENTS.md "Commands do no I/O"): scanned by
/// `check_commands`.
pub const COMMANDS_DIR: &str = "crates/emblem-engine/src/cmds";

/// The store crate as a path root, and the only items of it a command may name: the record it
/// builds is applied by the engine (`Persisted`, `Record`); everything else in the store
/// (`Store`, `Writer`, `ProfileTx`, ...) does I/O.
const STORE_CRATE: &str = "emblem_store";
const STORE_ITEMS_ALLOWED: &[&str] = &["Persisted", "Record"];
const COMMANDS_FIX: &str = "a command returns events and effects and the engine applies them through its ports; of emblem_store name only `Persisted` and `Record`";
const COMMANDS_STD_FIX: &str = "a command returns events and effects and the engine applies them through its ports; it takes the time from `Ctx::now`, never a clock or a thread of its own";

/// Scan the engine's command sources (`COMMANDS_DIR`): no path under `std` that `FORBIDDEN_STD`
/// lists (files, sockets, processes, threads, clocks), no `Instant::now` / `SystemTime::now` by
/// name (`CLOCK_TYPES`, as the L0-L2 scan), and every path that starts at `emblem_store`
/// must name `Persisted` or `Record` (or something below them, `Record::Session`). A glob, the
/// crate itself (`use emblem_store::{self}`) or an alias (`use emblem_store as s;`, which would
/// hide the items from this scan) is a violation too. A token scan, like `check`.
pub fn check_commands(files: &[(PathBuf, String)]) -> Vec<Violation> {
    files
        .iter()
        .flat_map(|(path, src)| scan_commands(path, &lex(src).tokens))
        .collect()
}

fn scan_commands(file: &Path, toks: &[Token]) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(Token { tok, line }) = toks.get(i) {
        let violation = |what: String, line: usize| Violation {
            file: file.to_path_buf(),
            line,
            what,
            scope: COMMANDS_SCOPE,
            fix: COMMANDS_FIX,
        };
        // The standard library's effects (`forbidden_std`, Task 17): a command does no I/O and
        // reads no clock.
        if matches!(tok, Tok::Ident(n) if n == "std")
            && tok_at(toks, i + 1) == Some(&Tok::PathSep)
            && is_path_root(toks, i)
        {
            let mut paths = Vec::new();
            let mut j = i + 2;
            parse_tree(toks, &mut j, vec!["std".into()], &mut paths);
            for (path, path_line) in paths {
                if forbidden_std(&path).is_some() {
                    out.push(Violation {
                        fix: COMMANDS_STD_FIX,
                        ..violation(path.join("::"), path_line)
                    });
                }
            }
            i = j.max(i + 1);
            continue;
        }
        // A clock read however `std::time` was brought in (`use std::time;` then
        // `time::Instant::now()`): the L0-L2 scan's `X::now` rule (Task 17a fix round 1).
        if let Tok::Ident(name) = tok
            && CLOCK_TYPES.contains(&name.as_str())
            && tok_at(toks, i + 1) == Some(&Tok::PathSep)
            && matches!(tok_at(toks, i + 2), Some(Tok::Ident(n)) if n == "now")
        {
            out.push(Violation {
                fix: COMMANDS_STD_FIX,
                ..violation(format!("{name}::now"), *line)
            });
            i += 1;
            continue;
        }
        let is_store = matches!(tok, Tok::Ident(n) if n == STORE_CRATE);
        if !is_store || !is_path_root(toks, i) {
            i += 1;
            continue;
        }
        if tok_at(toks, i + 1) == Some(&Tok::PathSep) {
            let mut paths = Vec::new();
            let mut j = i + 2;
            parse_tree(toks, &mut j, vec![STORE_CRATE.into()], &mut paths);
            for (path, path_line) in paths {
                let allowed = path
                    .get(1)
                    .is_some_and(|item| STORE_ITEMS_ALLOWED.contains(&item.as_str()));
                if !allowed {
                    out.push(violation(path.join("::"), path_line));
                }
            }
            i = j.max(i + 1);
            continue;
        }
        // `use emblem_store;`, `use emblem_store as s;`, `extern crate emblem_store as s;`.
        let after_use = i
            .checked_sub(1)
            .and_then(|p| tok_at(toks, p))
            .is_some_and(|t| matches!(t, Tok::Ident(k) if k == "use" || k == "crate"));
        if after_use {
            out.push(violation(STORE_CRATE.into(), *line));
        }
        i += 1;
    }
    out
}

fn tok_at(toks: &[Token], i: usize) -> Option<&Tok> {
    toks.get(i).map(|t| &t.tok)
}

/// Keywords after which a path may start: `fn f() -> ::std::...`, `&mut ::std::...`,
/// `impl ::std::...`, `x as ::std::...`. Any other identifier before `::` is a path segment
/// (`foo::std`), and so are `crate`, `self`, `super` and `Self`.
const KEYWORDS_BEFORE_PATH: &[&str] = &[
    "as", "async", "await", "break", "const", "continue", "dyn", "else", "enum", "extern", "fn",
    "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
    "return", "static", "struct", "trait", "type", "unsafe", "use", "where", "while", "yield",
];

/// Does the path starting at `toks[i]` start at the root? `a::std` is `a`'s module `std`, not the
/// crate; `::std` and a plain `std` are the crate. A leading `::` is the root unless the token
/// before it is an identifier that is not a keyword, i.e. a path segment.
fn is_path_root(toks: &[Token], i: usize) -> bool {
    if i.checked_sub(1).and_then(|p| tok_at(toks, p)) != Some(&Tok::PathSep) {
        return true;
    }
    match i.checked_sub(2).and_then(|p| tok_at(toks, p)) {
        Some(Tok::Ident(k)) => KEYWORDS_BEFORE_PATH.contains(&k.as_str()),
        _ => true,
    }
}

/// Expand a use tree / path tail at `toks[*i]` below `prefix` into full paths with the line of
/// their last token. `*i` ends after what was consumed.
fn parse_tree(
    toks: &[Token],
    i: &mut usize,
    prefix: Vec<String>,
    out: &mut Vec<(Vec<String>, usize)>,
) {
    let Some(first) = toks.get(*i) else { return };
    let line = first.line;
    match &first.tok {
        Tok::Punct('{') => {
            *i += 1;
            while let Some(t) = tok_at(toks, *i) {
                match t {
                    Tok::Punct('}') => {
                        *i += 1;
                        break;
                    }
                    Tok::Punct(',') => *i += 1,
                    Tok::Ident(_) | Tok::Punct('{' | '*') => {
                        parse_tree(toks, i, prefix.clone(), out);
                    }
                    _ => break,
                }
            }
        }
        Tok::Punct('*') => {
            *i += 1;
            let mut path = prefix;
            path.push("*".into());
            out.push((path, line));
        }
        Tok::Ident(name) => {
            *i += 1;
            let mut path = prefix;
            if name != "self" {
                path.push(name.clone());
            }
            if tok_at(toks, *i) == Some(&Tok::PathSep) {
                *i += 1;
                parse_tree(toks, i, path, out);
                return;
            }
            // `as Alias`
            if matches!(tok_at(toks, *i), Some(Tok::Ident(a)) if a == "as") {
                *i += 1;
                if matches!(tok_at(toks, *i), Some(Tok::Ident(_))) {
                    *i += 1;
                }
            }
            out.push((path, line));
        }
        _ => {}
    }
}

/// Is `short` a leading part of `long`?
fn is_prefix(short: &[&str], long: &[String]) -> bool {
    short.len() <= long.len() && short.iter().zip(long).all(|(a, b)| *a == b.as_str())
}

/// The reason a path under `std` is forbidden, if it is.
fn forbidden_std(path: &[String]) -> Option<&'static str> {
    let (head, glob) = match path.split_last() {
        Some((last, head)) if last == "*" => (head, true),
        _ => (path, false),
    };
    FORBIDDEN_STD
        .iter()
        .find(|(forbidden, _)| {
            is_prefix(forbidden, head)
                // `use std::time::*;` brings `std::time::Instant` in
                || (glob
                    && head.len() < forbidden.len()
                    && head.iter().zip(forbidden.iter()).all(|(h, f)| h.as_str() == *f))
        })
        .map(|(_, why)| *why)
}

fn scan(file: &Path, toks: &[Token]) -> Vec<Violation> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(Token { tok, line }) = toks.get(i) {
        let Tok::Ident(name) = tok else {
            i += 1;
            continue;
        };
        let followed_by_path = tok_at(toks, i + 1) == Some(&Tok::PathSep);
        let violation = |what: String, fix: &'static str| Violation {
            file: file.to_path_buf(),
            line: *line,
            what,
            scope: PURE_SCOPE,
            fix,
        };
        if name == "std" && followed_by_path && is_path_root(toks, i) {
            let mut paths = Vec::new();
            let mut j = i + 2;
            parse_tree(toks, &mut j, vec!["std".into()], &mut paths);
            for (path, path_line) in paths {
                if let Some(why) = forbidden_std(&path) {
                    out.push(Violation {
                        line: path_line,
                        ..violation(path.join("::"), why)
                    });
                }
            }
            i = j.max(i + 1);
            continue;
        }
        if followed_by_path
            && is_path_root(toks, i)
            && let Some((_, why)) = FORBIDDEN_CRATES
                .iter()
                .find(|(pattern, _)| layers::pattern_matches(pattern, name))
        {
            out.push(violation(name.clone(), why));
        }
        if followed_by_path
            && CLOCK_TYPES.contains(&name.as_str())
            && matches!(tok_at(toks, i + 2), Some(Tok::Ident(n)) if n == "now")
        {
            out.push(violation(format!("{name}::now"), CLOCK_NOW_FIX));
        }
        i += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, src: &str) -> (PathBuf, String) {
        (PathBuf::from(path), src.to_owned())
    }

    fn domain(src: &str) -> Vec<Violation> {
        check(&[file("crates/emblem-domain/src/lib.rs", src)])
    }

    fn whats(src: &str) -> Vec<String> {
        domain(src).into_iter().map(|v| v.what).collect()
    }

    #[test]
    fn purity_flags_std_fs_in_domain() {
        let v = check(&[file(
            "crates/emblem-domain/src/history.rs",
            "use std::collections::HashMap;\nuse std::fs;\nfn f() {}\n",
        )]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert_eq!(
            v[0].file,
            PathBuf::from("crates/emblem-domain/src/history.rs")
        );
        assert_eq!(v[0].line, 2);
        assert_eq!(v[0].what, "std::fs");
        let s = v[0].render();
        assert!(
            s.starts_with("verify[purity] FAIL crates/emblem-domain/src/history.rs:2  std::fs"),
            "{s}"
        );
        assert!(s.contains("\n  fix:"), "{s}");
    }

    #[test]
    fn purity_allows_std_collections() {
        let src = "\
use std::collections::{BTreeMap, HashMap, HashSet};
use std::time::Duration;
use std::{fmt, io::Write, sync::Arc};
use core::time::Duration as D;
fn f(m: &mut HashMap<String, Duration>) -> std::time::Duration { std::time::Duration::ZERO }
";
        assert!(domain(src).is_empty(), "{:?}", domain(src));
    }

    #[test]
    fn every_forbidden_std_path_is_flagged() {
        for path in [
            "std::fs::File",
            "std::fs::read_to_string",
            "std::net::TcpStream",
            "std::process::Command",
            "std::thread::spawn",
            "std::time::SystemTime",
            "std::time::Instant",
        ] {
            let use_form = format!("use {path};\n");
            assert_eq!(whats(&use_form), [path], "{use_form}");
            let call_form = format!("fn f() {{ let _ = {path}; }}\n");
            assert_eq!(whats(&call_form), [path], "{call_form}");
        }
    }

    #[test]
    fn grouped_and_renamed_imports_are_flagged() {
        assert_eq!(
            whats("use std::{fs, time::{Duration, Instant}};"),
            ["std::fs", "std::time::Instant"]
        );
        assert_eq!(
            whats("use std::time::{self, SystemTime as Clock};"),
            ["std::time::SystemTime"]
        );
        assert_eq!(
            whats("use std::{net::{self, TcpListener}, thread};"),
            ["std::net", "std::net::TcpListener", "std::thread"]
        );
        assert_eq!(whats("use ::std::process;"), ["std::process"]);
    }

    #[test]
    fn glob_imports_of_a_parent_of_a_forbidden_path_are_flagged() {
        assert_eq!(whats("use std::time::*;"), ["std::time::*"]);
        assert_eq!(whats("use std::*;"), ["std::*"]);
        // a glob of a harmless module is fine
        assert!(domain("use std::collections::*;\nuse std::fmt::*;").is_empty());
    }

    #[test]
    fn instant_and_system_time_now_are_flagged_by_name() {
        // `use std::time;` then `time::Instant::now()` slips past the path rule
        assert_eq!(
            whats("use std::time;\nfn f() { let _ = time::Instant::now(); }"),
            ["Instant::now"]
        );
        assert_eq!(whats("fn f() { SystemTime::now(); }"), ["SystemTime::now"]);
        // a method called `now` on something else is fine
        assert!(domain("fn f(c: &Clock) { c.now(); Clock::now(); }").is_empty());
    }

    #[test]
    fn forbidden_crates_are_flagged_at_the_path_root() {
        assert_eq!(whats("use tokio::sync::Mutex;"), ["tokio"]);
        assert_eq!(whats("#[tokio::main]\nasync fn main() {}"), ["tokio"]);
        assert_eq!(whats("use redb::Database;"), ["redb"]);
        assert_eq!(whats("use gpui::App;"), ["gpui"]);
        assert_eq!(whats("use windows::Win32::Foundation::HWND;"), ["windows"]);
        assert_eq!(
            whats("use windows_sys::Win32::Foundation::HWND;"),
            ["windows_sys"]
        );
        assert_eq!(
            whats("use webview2_com::Microsoft::Web::WebView2::Win32::*;"),
            ["webview2_com"]
        );
        assert_eq!(whats("use objc2::rc::Retained;"), ["objc2"]);
        assert_eq!(
            whats("use objc2_foundation::NSString;"),
            ["objc2_foundation"]
        );
        // a module or a variable of the same name is not the crate
        assert!(domain("use crate::redb::Row;\nfn f(gpui: u8) -> u8 { gpui }").is_empty());
        assert!(domain("mod tokio {}\nfn f() { self::tokio::x(); a::gpui::y(); }").is_empty());
    }

    /// `::std::...` after a keyword, an arrow, `=>`, `<`, `&mut`, `dyn` or `impl` is still the
    /// standard library, wherever the path sits.
    #[test]
    fn leading_colon_std_paths_are_flagged() {
        for (src, what) in [
            (
                "fn f() -> ::std::thread::JoinHandle<()> { g() }",
                "std::thread::JoinHandle",
            ),
            (
                "fn f() { match x { _ => ::std::fs::read(\"a\") } }",
                "std::fs::read",
            ),
            ("fn f(x: &mut ::std::fs::File) {}", "std::fs::File"),
            (
                "fn f(x: &dyn ::std::net::ToSocketAddrs) {}",
                "std::net::ToSocketAddrs",
            ),
            (
                "fn f(x: impl ::std::net::ToSocketAddrs) {}",
                "std::net::ToSocketAddrs",
            ),
            (
                "fn f() { let _ = 1 as ::std::thread::Id; }",
                "std::thread::Id",
            ),
            (
                "fn f() { let _ = ::std::fs::read(\"a\"); }",
                "std::fs::read",
            ),
            ("fn f() { if ::std::fs::exists() {} }", "std::fs::exists"),
            (
                "fn f() { for e in ::std::fs::read_dir(\".\") {} }",
                "std::fs::read_dir",
            ),
            (
                "fn f<T>() where T: ::std::thread::Builder {}",
                "std::thread::Builder",
            ),
            ("fn f(x: Vec<::std::fs::File>) {}", "std::fs::File"),
            ("fn f(x: &'static ::std::fs::File) {}", "std::fs::File"),
            (
                "fn f() { return ::std::process::exit(1); }",
                "std::process::exit",
            ),
            ("use ::std::process;", "std::process"),
            ("pub use ::std::time::Instant;", "std::time::Instant"),
            (
                "fn f() { let _ = (::std::fs::read(\"a\"), 1); }",
                "std::fs::read",
            ),
            (
                "fn f() { let _ = [::std::fs::read(\"a\")]; }",
                "std::fs::read",
            ),
            ("fn f() { x, ::std::fs::read(\"a\") }", "std::fs::read"),
            ("fn f() { let _ = -::std::fs::X; }", "std::fs::X"),
            ("fn f() { let _ = !::std::fs::X; }", "std::fs::X"),
            ("fn f() { let _ = &::std::fs::X; }", "std::fs::X"),
            ("fn f() { let _ = a == ::std::fs::X; }", "std::fs::X"),
            ("fn f() { x.then(|| ::std::fs::X) }", "std::fs::X"),
            ("fn f() { let a: ::std::net::X; }", "std::net::X"),
        ] {
            assert_eq!(whats(src), [what], "{src}");
        }
        // the crates too
        assert_eq!(
            whats("fn f() -> ::tokio::task::JoinHandle<()> { g() }"),
            ["tokio"]
        );
        assert_eq!(whats("fn f(x: &mut ::redb::Database) {}"), ["redb"]);
    }

    /// `a::std` is a module of `a`, not the crate, whatever `a` is.
    #[test]
    fn std_as_a_path_segment_is_not_the_crate() {
        for src in [
            "fn f() { foo::std::fs::read(); }",
            "fn f() { self::std::fs::read(); }",
            "fn f() { super::std::fs::read(); }",
            "fn f() { crate::std::fs::read(); }",
            "fn f() { Self::std::fs::read(); }",
            "use foo::std::thread;",
            "fn f() -> foo::std::thread::X { g() }",
            "fn f() { a::b::c::std::net::X; }",
        ] {
            assert!(domain(src).is_empty(), "{src}: {:?}", domain(src));
        }
    }

    #[test]
    fn comments_and_strings_are_not_code() {
        let src = "\
//! Never `use std::fs` here; no std::thread::spawn either.
/// std::time::Instant is for the clock port.
// use tokio::spawn;
/* use redb::Database; */
const MSG: &str = \"std::fs::read and tokio::spawn\";
const RAW: &str = r#\"use gpui::App;\"#;
";
        assert!(domain(src).is_empty(), "{:?}", domain(src));
    }

    #[test]
    fn every_violation_is_listed_with_its_line() {
        let src = "use std::fs;\n\nuse std::thread;\nuse tokio::spawn;\n";
        let v = domain(src);
        assert_eq!(
            v.iter()
                .map(|v| (v.line, v.what.as_str()))
                .collect::<Vec<_>>(),
            [(1, "std::fs"), (3, "std::thread"), (4, "tokio")]
        );
    }

    fn commands(src: &str) -> Vec<String> {
        check_commands(&[file("crates/emblem-engine/src/cmds/tab.rs", src)])
            .into_iter()
            .map(|v| v.what)
            .collect()
    }

    #[test]
    fn commands_may_name_persisted_and_record_only() {
        for src in [
            "use emblem_store::{Persisted, Record};",
            "use emblem_store::Record;\nfn f(r: &Record) {}",
            "fn f(p: emblem_store::Persisted<emblem_store::Record>) {}",
            "fn f() { let _ = emblem_store::Record::Session; }",
            "use ::emblem_store::Persisted;",
            "use emblem_store::Record as Rec;",
            // comments, strings and a module of that name inside another path are not it
            "// emblem_store::Store::open\nconst S: &str = \"emblem_store::Writer\";",
            "fn f() { crate::emblem_store::Store::x(); a::emblem_store::Writer::y(); }",
        ] {
            assert!(commands(src).is_empty(), "{src}: {:?}", commands(src));
        }
    }

    #[test]
    fn commands_naming_other_store_items_are_flagged() {
        for (src, what) in [
            ("use emblem_store::Store;", vec!["emblem_store::Store"]),
            (
                "use emblem_store::{Record, Writer, tx::ProfileTx};",
                vec!["emblem_store::Writer", "emblem_store::tx::ProfileTx"],
            ),
            (
                "fn f() { emblem_store::Store::open(p); }",
                vec!["emblem_store::Store::open"],
            ),
            ("use emblem_store::*;", vec!["emblem_store::*"]),
            ("use emblem_store::{self};", vec!["emblem_store"]),
            ("use emblem_store as store;", vec!["emblem_store"]),
            ("use emblem_store;", vec!["emblem_store"]),
            ("extern crate emblem_store as s;", vec!["emblem_store"]),
            (
                "fn f() -> ::emblem_store::WriterHandle { g() }",
                vec!["emblem_store::WriterHandle"],
            ),
            (
                "fn f() { emblem_store::profile_dir(h, w); }",
                vec!["emblem_store::profile_dir"],
            ),
        ] {
            assert_eq!(commands(src), what, "{src}");
        }
        let v = check_commands(&[file(
            "crates/emblem-engine/src/cmds/x.rs",
            "\nuse emblem_store::Store;",
        )]);
        assert_eq!(v[0].line, 2);
        assert!(
            v[0].render().contains("commands do no I/O"),
            "{}",
            v[0].render()
        );
    }

    /// Task 17: the commands use none of the standard library's effects either (`forbidden_std`:
    /// files, sockets, processes, threads, clocks); a command takes its time from `Ctx::now`.
    #[test]
    fn commands_use_no_std_effects() {
        for (src, what) in [
            ("use std::fs;", vec!["std::fs"]),
            (
                "use std::{fs::File, time::Instant};",
                vec!["std::fs::File", "std::time::Instant"],
            ),
            (
                "fn f() { std::thread::spawn(g); }",
                vec!["std::thread::spawn"],
            ),
            (
                "fn f() { let _ = ::std::time::SystemTime::now(); }",
                vec!["std::time::SystemTime::now"],
            ),
            ("use std::net::TcpStream;", vec!["std::net::TcpStream"]),
            ("use std::process::Command;", vec!["std::process::Command"]),
            ("use std::time::*;", vec!["std::time::*"]),
        ] {
            assert_eq!(commands(src), what, "{src}");
        }
        for src in [
            "use std::collections::BTreeSet;",
            "use std::borrow::Cow;\nfn f() { let s = std::collections::BTreeSet::<u8>::new(); }",
            "use std::time::Duration;",
            "// std::fs::read\nconst S: &str = \"std::thread::spawn\";",
        ] {
            assert!(commands(src).is_empty(), "{src}: {:?}", commands(src));
        }
        let v = check_commands(&[file("crates/emblem-engine/src/cmds/x.rs", "\nuse std::fs;")]);
        assert_eq!(v[0].line, 2);
        assert!(
            v[0].render().contains("commands do no I/O"),
            "{}",
            v[0].render()
        );
    }

    /// Task 17a fix round 1 (I-1): a clock read through `use std::time;` (`time::Instant::now()`)
    /// is caught by the `X::now` rule the L0-L2 scan has, here too.
    #[test]
    fn commands_read_no_clock_through_a_time_module() {
        for (src, what) in [
            (
                "use std::time;\nfn f() { time::Instant::now(); }",
                vec!["Instant::now"],
            ),
            (
                "use std::time;\nfn f() { let t = time::SystemTime::now(); }",
                vec!["SystemTime::now"],
            ),
            (
                "use std::time::{self};\nfn f() { time::SystemTime::now(); }",
                vec!["SystemTime::now"],
            ),
            // The full path is one finding, not two.
            (
                "fn f() { std::time::Instant::now(); }",
                vec!["std::time::Instant::now"],
            ),
        ] {
            assert_eq!(commands(src), what, "{src}");
        }
        for src in [
            "use std::time::Duration;\nfn f() { let d = Duration::from_millis(1); }",
            "fn f(ctx: &Ctx) { let t = ctx.now(); let c = Clock::now(); }",
        ] {
            assert!(commands(src).is_empty(), "{src}: {:?}", commands(src));
        }
        let v = check_commands(&[file(
            "crates/emblem-engine/src/cmds/x.rs",
            "use std::time;\nfn f() { time::Instant::now(); }",
        )]);
        assert!(
            v[0].render().contains("commands do no I/O") && v[0].render().contains("Ctx::now"),
            "{}",
            v[0].render()
        );
    }

    #[test]
    fn the_engine_commands_name_no_store_io() {
        let root = crate::repo_root();
        let files = crate::rust_files(&root, &root.join(COMMANDS_DIR)).unwrap();
        assert!(files.len() > 3, "the commands are in {COMMANDS_DIR}");
        let found = check_commands(&files);
        assert!(found.is_empty(), "{found:?}");
    }

    #[test]
    fn only_l0_to_l2_crates_are_pure() {
        for k in ["emblem-primitives", "emblem-blueprint", "emblem-domain"] {
            assert!(is_pure_crate(k), "{k}");
        }
        for (k, _) in layers::TABLE {
            let pure = matches!(layers::classify(k), Some(layers::Class::Layer(0..=2)));
            assert_eq!(is_pure_crate(k), pure, "{k}");
        }
        assert!(!is_pure_crate("unknown"));
    }
}
