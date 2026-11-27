//! `unsafe`: where unsafe code may live, how it is justified, and how FFI callbacks are guarded
//! (ADR-002, R5, R8).
//!
//! Five checks:
//! 1. **Allow-list.** The `unsafe` keyword appears only in the crates of [`UNSAFE_ALLOWED`]
//!    (`emblem-sys-mac`, `emblem-web-wk`, and from P7 `emblem-sys-win`, `emblem-web-wv2`: ADR-007). Any `unsafe` token elsewhere is a violation, the
//!    `#[unsafe(no_mangle)]` attribute form included.
//! 2. **`// SAFETY:` comment.** Every `unsafe` block, `unsafe fn`, `unsafe impl`, `unsafe trait`
//!    and `unsafe extern` block has a plain `//` comment line starting with `SAFETY:` in a
//!    comment block that ends directly above it. A comment block is a run of consecutive
//!    comment-only `//` lines, so a justification may take several lines and a `///` doc comment
//!    may sit above or below the `SAFETY:` line. "Directly above" means either of
//!    - the line above the `unsafe` keyword, or
//!    - the line above the **statement or item that holds it**, attributes included. This is the
//!      layout clippy's `undocumented_unsafe_blocks` accepts, and rustfmt's: the comment above
//!      `let x: T =` with `unsafe { .. }` on the next line; the comment above an
//!      `#[allow(unsafe_code)]` or `#[inline]` line that sits above `unsafe impl` / `unsafe fn`.
//!
//!    The statement starts after the previous `;`, after an enclosing `{`, or after a `}` that does
//!    not continue the expression (`.` or `?` next); so an unrelated statement between the comment
//!    and the `unsafe` is still a finding, and so is a comment above a `fn` for an `unsafe` block
//!    inside it. A blank line, a `/* */` comment or a comment on the same line as code does not
//!    count. The attribute form `#[unsafe(...)]` and function pointer types
//!    (`unsafe extern "C" fn(i32)`) are not unsafe code and need no comment.
//! 3. **Trampoline guard (R5).** The body of every `extern "<abi>" fn` item (any ABI but
//!    `"Rust"`) and the closure body of every `RcBlock::new(` (also `RcBlock::<T>::new(`, an alias
//!    `use block2::RcBlock as B;` then `B::new(`, and the qualified `<RcBlock<T>>::new(`,
//!    `<::block2::RcBlock>::new(`, `<B<T>>::new(`) starts
//!    with the crate's guard call: `trampoline::guard(` in `emblem-sys-mac`, `wk::guard(` in
//!    `emblem-web-wk` ([`GUARDS`]); a leading `crate::` and a turbofish (`guard::<T>(`) are
//!    accepted. Comments before it do not count as a statement. In any other
//!    crate there is no guard, so an `extern` callback there is a violation: callbacks live in the
//!    two unsafe crates.
//! 4. **Lint tables (ruling A).** `unsafe_code` is `forbid` in the root `[workspace.lints.rust]`;
//!    in the two unsafe crates, `[lints.rust]` is exactly `unsafe_code = "deny"` and
//!    `[lints.clippy]` is the root `[workspace.lints.clippy]` plus
//!    `undocumented_unsafe_blocks = "deny"`. Cargo forbids `workspace = true` next to overrides,
//!    so the crates repeat the table; this check keeps the three in step.
//!
//! 5. **Workspace lints (Task 17).** Every other workspace member's manifest says
//!    `[lints] workspace = true`, so no crate can drop a deny lint with a table of its own.
//!
//! This is a token scan (`lex`), not a parser. Comments and strings are ignored. Known limits:
//! - Rule 3 sees `extern ... fn name(...) { ... }` and the `RcBlock::new(` forms above only. Not
//!   followed: an alias made in another file (`pub use block2::RcBlock as B;` in one module, `B`
//!   used from another: aliases are read per file), a `type B = RcBlock<..>;` alias, and the other
//!   constructor `RcBlock::with_encoding(..)`. It does not see
//!   objc2 `define_class!` methods (`#[unsafe(method(...))]`), `block2::StackBlock`, or a GPUI
//!   callback closure: those are reviewed by hand, as ADR-002 item 4 asks.
//! - An `RcBlock::new` whose argument is not a closure literal (`RcBlock::new(handler)`) is
//!   flagged, because its body cannot be checked here.
//! - A comment on the closing line of a multi-line string literal can look like a comment-only
//!   line to rule 2.
//! - Rule 2 finds the statement by its `;` and braces. `,` is no boundary, so for an `unsafe` in
//!   a match arm a comment above the whole `match` counts; and an `unsafe` block inside an
//!   `if c { .. }` of a `let` needs its comment inside the braces.
//! - `unsafe` produced by a macro expansion is not seen; the compiler's lints still apply to it.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::lex::{Comment, CommentKind, Lexed, Tok, Token, lex};

/// The crates that may hold `unsafe` (ADR-002 item 2): `(crate, what it is for)`. A new platform
/// crate joins by an ADR that supersedes the list, in the commit that creates it.
pub const UNSAFE_ALLOWED: &[(&str, &str)] = &[
    (
        "emblem-sys-mac",
        "NSView hosting in GPUI windows, overlay windows, memory pressure, keychain, Touch ID",
    ),
    (
        "emblem-web-wk",
        "WKWebView, content rule lists, user scripts",
    ),
    (
        "emblem-sys-win",
        "child HWND hosting, overlays, memory pressure, process stats, script pipe, Credential Manager, Windows Hello, the updater's system half (ADR-007)",
    ),
    (
        "emblem-web-wv2",
        "WebView2 WebEngine, request filters, user scripts (ADR-007)",
    ),
];

/// The module that holds the FFI guard in each unsafe crate (ADR-002 item 4): L5 crates never
/// depend on each other, so each has its own, with the same contract.
pub const GUARDS: &[(&str, &str)] = &[
    ("emblem-sys-mac", "trampoline"),
    ("emblem-web-wk", "wk"),
    ("emblem-sys-win", "trampoline"),
    ("emblem-web-wv2", "wv"),
];

/// One crate's sources: every `.rs` file under the crate directory, with its path relative to the
/// repo root.
#[derive(Debug, Clone)]
pub struct CrateSrc {
    pub name: String,
    pub files: Vec<(PathBuf, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Violation {
    UnsafeOutsideAllowList {
        krate: String,
        file: PathBuf,
        line: usize,
    },
    MissingSafety {
        krate: String,
        file: PathBuf,
        line: usize,
        /// `block`, `fn`, `impl`, `trait`, `extern block` or `unsafe`.
        form: &'static str,
    },
    MissingGuard {
        krate: String,
        file: PathBuf,
        line: usize,
        what: String,
        /// The guard call the body must start with; `None` where the crate has no guard.
        expected: Option<String>,
    },
    LintDrift {
        /// A crate name, or `workspace` for the root manifest.
        krate: String,
        /// `rust` or `clippy`.
        table: &'static str,
        lint: String,
        expected: Option<String>,
        found: Option<String>,
    },
    /// A member that neither takes the workspace's lints nor is one of the unsafe crates.
    NoWorkspaceLints {
        krate: String,
        /// The manifest, relative to the repo.
        manifest: String,
    },
}

fn show(path: &Path) -> String {
    crate::slashes(&path.display().to_string())
}

impl Violation {
    /// The line of the finding (0 for a lint table, which has no source line).
    pub fn line(&self) -> usize {
        match self {
            Violation::UnsafeOutsideAllowList { line, .. }
            | Violation::MissingSafety { line, .. }
            | Violation::MissingGuard { line, .. } => *line,
            Violation::LintDrift { .. } | Violation::NoWorkspaceLints { .. } => 0,
        }
    }

    /// One finding: a location, the problem, and a `fix:` hint.
    pub fn render(&self) -> String {
        match self {
            Violation::UnsafeOutsideAllowList { krate, file, line } => format!(
                "verify[unsafe] FAIL {}:{line}  `unsafe` in {krate}: only {} may hold unsafe code\n  fix: put the call behind a safe function in one of those crates; a new unsafe crate needs an ADR that supersedes ADR-002",
                show(file),
                allowed_names()
            ),
            Violation::MissingSafety {
                file, line, form, ..
            } => format!(
                "verify[unsafe] FAIL {}:{line}  unsafe {form} without a `// SAFETY:` line directly above it\n  fix: add `// SAFETY: <why this is sound: which invariant holds, and where it is established>` on the line above (ADR-002 item 3)",
                show(file)
            ),
            Violation::MissingGuard {
                krate,
                file,
                line,
                what,
                expected,
            } => match expected {
                Some(guard) => format!(
                    "verify[unsafe] FAIL {}:{line}  {what} in {krate}: the body must start with `{guard}`\n  fix: wrap the body in {guard}...); a panic must never unwind across FFI (R5, ADR-002 item 4)",
                    show(file)
                ),
                None => format!(
                    "verify[unsafe] FAIL {}:{line}  {what} in {krate}: this crate has no FFI guard\n  fix: FFI callbacks live in the unsafe crates: emblem-sys-mac (trampoline::guard), emblem-web-wk (wk::guard), and on Windows emblem-sys-win (trampoline::guard) and emblem-web-wv2 (wv::guard) (R5, ADR-002 item 4, ADR-007)",
                    show(file)
                ),
            },
            Violation::LintDrift {
                krate,
                table,
                lint,
                expected,
                found,
            } => {
                let (file, section) = if krate == "workspace" {
                    ("Cargo.toml".to_owned(), format!("workspace.lints.{table}"))
                } else {
                    (
                        format!("crates/{krate}/Cargo.toml"),
                        format!("lints.{table}"),
                    )
                };
                let text = |v: &Option<String>| {
                    v.as_ref()
                        .map_or("absent".to_owned(), |v| format!("`{lint} = {v:?}`"))
                };
                format!(
                    "verify[unsafe] FAIL {file}  [{section}] {lint}: expected {}, found {}\n  fix: keep the lint tables in step (ADR-002 'Mechanics', ADR-007): the root [workspace.lints] and, in every unsafe crate (emblem-sys-mac, emblem-web-wk, emblem-sys-win, emblem-web-wv2), the same clippy table plus `undocumented_unsafe_blocks = \"deny\"` and `[lints.rust] unsafe_code = \"deny\"`",
                    text(expected),
                    text(found)
                )
            }
            Violation::NoWorkspaceLints { krate, manifest } => format!(
                "verify[unsafe] FAIL {manifest}  {krate} does not take the workspace's lints (`[lints] workspace = true`): its own table, or none, can drop a deny lint (AGENTS.md 'Never crash, lints')\n  fix: add `[lints]` with `workspace = true` to {manifest} and no other lint table; only the unsafe crates (emblem-sys-mac, emblem-web-wk, emblem-sys-win, emblem-web-wv2) repeat the tables (ADR-002, ADR-007)"
            ),
        }
    }
}

fn allowed_names() -> String {
    UNSAFE_ALLOWED
        .iter()
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join(", ")
}

// ---- source rules --------------------------------------------------------------------------

fn tok_at(toks: &[Token], i: usize) -> Option<&Tok> {
    toks.get(i).map(|t| &t.tok)
}

fn is_ident(toks: &[Token], i: usize, name: &str) -> bool {
    matches!(tok_at(toks, i), Some(Tok::Ident(n)) if n == name)
}

fn is_punct(toks: &[Token], i: usize, c: char) -> bool {
    tok_at(toks, i) == Some(&Tok::Punct(c))
}

/// Check the source rules (1 to 3) over the given crates.
pub fn check(crates: &[CrateSrc]) -> Vec<Violation> {
    let mut out = Vec::new();
    for c in crates {
        let allowed = UNSAFE_ALLOWED.iter().any(|(k, _)| *k == c.name);
        for (path, src) in &c.files {
            let lexed = lex(src);
            let mut found = unsafe_rules(&c.name, path, &lexed, allowed);
            found.extend(guard_rules(&c.name, path, &lexed.tokens));
            found.sort_by_key(Violation::line);
            found.dedup();
            out.extend(found);
        }
    }
    out
}

/// What kind of unsafe code the `unsafe` keyword at `toks[i]` starts, if it needs a SAFETY line.
fn safety_form(toks: &[Token], i: usize) -> Option<&'static str> {
    let item_fn =
        |k: usize| is_ident(toks, k, "fn") && matches!(tok_at(toks, k + 1), Some(Tok::Ident(_)));
    match tok_at(toks, i + 1) {
        Some(Tok::Punct('{')) => Some("block"),
        // `#[unsafe(no_mangle)]`
        Some(Tok::Punct('(')) => None,
        Some(Tok::Ident(next)) => match next.as_str() {
            // `unsafe fn(u8)` is a pointer type
            "fn" => item_fn(i + 1).then_some("fn"),
            "impl" => Some("impl"),
            "trait" => Some("trait"),
            "extern" => {
                let k = i + 2 + usize::from(matches!(tok_at(toks, i + 2), Some(Tok::Str(_))));
                if is_ident(toks, k, "fn") {
                    item_fn(k).then_some("fn")
                } else if is_punct(toks, k, '{') {
                    Some("extern block")
                } else {
                    Some("unsafe")
                }
            }
            _ => Some("unsafe"),
        },
        _ => Some("unsafe"),
    }
}

/// Lines that hold a `//` comment and no code, by line number.
fn comment_only_lines(lexed: &Lexed) -> HashMap<usize, &Comment> {
    let code: HashSet<usize> = lexed.tokens.iter().map(|t| t.line).collect();
    lexed
        .comments
        .iter()
        .filter(|c| c.kind != CommentKind::Block && !code.contains(&c.line))
        .map(|c| (c.line, c))
        .collect()
}

/// Does the comment block that ends on the line above `line` hold a `// SAFETY:` line?
fn has_safety_above(comment_lines: &HashMap<usize, &Comment>, line: usize) -> bool {
    let mut l = line;
    while l > 1 {
        l -= 1;
        match comment_lines.get(&l) {
            Some(c)
                if c.kind == CommentKind::Line && c.text.trim_start().starts_with("SAFETY:") =>
            {
                return true;
            }
            Some(_) => {}
            None => return false,
        }
    }
    false
}

/// The index of the first token of the statement or item that holds `toks[i]`, attributes
/// included. Going back from `i`, a `;` or an unmatched `{` ends the search, and so does a `}`
/// unless a `.` or `?` follows it (`Foo { a: 1 }.bar(unsafe { .. })`); `(`, `)`, `[` and `]` are
/// part of the statement. A token scan, not a parser: `,` is no boundary, so in a match arm the
/// statement is the whole `match`.
fn statement_start(toks: &[Token], i: usize) -> usize {
    let mut depth = 0_usize;
    let mut start = i;
    for j in (0..i).rev() {
        match tok_at(toks, j) {
            Some(Tok::Punct(')' | ']')) => depth += 1,
            Some(Tok::Punct('}')) => {
                if depth == 0 && !matches!(tok_at(toks, j + 1), Some(Tok::Punct('.' | '?'))) {
                    break;
                }
                depth += 1;
            }
            Some(Tok::Punct('(' | '[')) => depth = depth.saturating_sub(1),
            Some(Tok::Punct('{')) => {
                if depth == 0 {
                    break;
                }
                depth -= 1;
            }
            Some(Tok::Punct(';')) if depth == 0 => break,
            _ => {}
        }
        start = j;
    }
    start
}

/// Rules 1 and 2: the allow-list and the SAFETY lines.
fn unsafe_rules(krate: &str, file: &Path, lexed: &Lexed, allowed: bool) -> Vec<Violation> {
    let comment_lines = comment_only_lines(lexed);
    let toks = &lexed.tokens;
    let mut out = Vec::new();
    for (i, t) in toks.iter().enumerate() {
        if !is_ident(toks, i, "unsafe") {
            continue;
        }
        if !allowed {
            out.push(Violation::UnsafeOutsideAllowList {
                krate: krate.to_owned(),
                file: file.to_path_buf(),
                line: t.line,
            });
        } else if let Some(form) = safety_form(toks, i)
            && !has_safety_above(&comment_lines, t.line)
            && !has_safety_above(
                &comment_lines,
                toks.get(statement_start(toks, i))
                    .map_or(t.line, |s| s.line),
            )
        {
            out.push(Violation::MissingSafety {
                krate: krate.to_owned(),
                file: file.to_path_buf(),
                line: t.line,
                form,
            });
        }
    }
    out
}

/// The index of the `{` that opens the body of the fn whose signature continues at `toks[from]`;
/// `None` for a declaration (`;` first).
fn fn_body_start(toks: &[Token], from: usize) -> Option<usize> {
    let mut depth = 0_usize;
    for (j, t) in toks.iter().enumerate().skip(from) {
        match t.tok {
            Tok::Punct('(' | '[') => depth += 1,
            Tok::Punct(')' | ']') => depth = depth.saturating_sub(1),
            Tok::Punct('{') if depth == 0 => return Some(j),
            Tok::Punct(';') if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// Where the body of the closure that starts at `toks[at]` begins (after a block's `{`), or
/// `None` if there is no closure literal there.
fn closure_body_start(toks: &[Token], at: usize) -> Option<usize> {
    let mut k = at + usize::from(is_ident(toks, at, "move"));
    if !is_punct(toks, k, '|') {
        return None;
    }
    k += 1;
    while tok_at(toks, k).is_some() && !is_punct(toks, k, '|') {
        k += 1;
    }
    if !is_punct(toks, k, '|') {
        return None;
    }
    k += 1;
    // `-> T { ... }`
    if is_punct(toks, k, '-') && is_punct(toks, k + 1, '>') {
        while tok_at(toks, k).is_some() && !is_punct(toks, k, '{') {
            k += 1;
        }
    }
    Some(k + usize::from(is_punct(toks, k, '{')))
}

/// If `toks[k]` is the `::` of a turbofish (`::<A, B<C>>`), the index after its closing `>`;
/// otherwise `k`. The `>` of an `->` inside the arguments (`dyn Fn() -> u8`) does not close it.
fn skip_turbofish(toks: &[Token], k: usize) -> usize {
    if tok_at(toks, k) != Some(&Tok::PathSep) || !is_punct(toks, k + 1, '<') {
        return k;
    }
    let mut depth = 0_usize;
    for j in k + 1..toks.len() {
        if is_punct(toks, j, '<') {
            depth += 1;
        } else if is_punct(toks, j, '>') && !is_punct(toks, j.saturating_sub(1), '-') {
            depth -= 1;
            if depth == 0 {
                return j + 1;
            }
        }
    }
    k
}

/// Does the code at `toks[at]` start with `<guard module>::guard(` (or `guard::<T>(`)?
fn starts_with_guard(toks: &[Token], at: usize, module: Option<&str>) -> bool {
    let Some(module) = module else { return false };
    let k = at
        + if is_ident(toks, at, "crate") && tok_at(toks, at + 1) == Some(&Tok::PathSep) {
            2
        } else {
            0
        };
    is_ident(toks, k, module)
        && tok_at(toks, k + 1) == Some(&Tok::PathSep)
        && is_ident(toks, k + 2, "guard")
        && is_punct(toks, skip_turbofish(toks, k + 3), '(')
}

/// Rule 3: the trampoline guard.
fn guard_rules(krate: &str, file: &Path, toks: &[Token]) -> Vec<Violation> {
    let module = GUARDS.iter().find(|(k, _)| *k == krate).map(|(_, m)| *m);
    let expected = module.map(|m| format!("{m}::guard("));
    let aliases = rcblock_aliases(toks);
    let mut out = Vec::new();
    let mut flag = |line: usize, what: String| {
        out.push(Violation::MissingGuard {
            krate: krate.to_owned(),
            file: file.to_path_buf(),
            line,
            what,
            expected: expected.clone(),
        });
    };
    for (i, t) in toks.iter().enumerate() {
        if is_ident(toks, i, "extern") {
            // `extern "C" fn name(...) { body }`; a bare `extern fn` is the C ABI
            let (abi, k) = match tok_at(toks, i + 1) {
                Some(Tok::Str(s)) => (s.as_str(), i + 2),
                _ => ("C", i + 1),
            };
            let Some(Tok::Ident(name)) = tok_at(toks, k + 1) else {
                continue; // a pointer type, an `extern { }` block, `extern crate`
            };
            if abi == "Rust" || !is_ident(toks, k, "fn") {
                continue;
            }
            let Some(body) = fn_body_start(toks, k + 2) else {
                continue;
            };
            if !starts_with_guard(toks, body + 1, module) {
                flag(t.line, format!("extern \"{abi}\" fn {name}"));
            }
        } else if is_ident(toks, i, "RcBlock")
            && let sep = skip_turbofish(toks, i + 1)
            && tok_at(toks, sep) == Some(&Tok::PathSep)
            && is_ident(toks, sep + 1, "new")
            && is_punct(toks, sep + 2, '(')
        {
            let ok = closure_body_start(toks, sep + 3)
                .is_some_and(|body| starts_with_guard(toks, body, module));
            if !ok {
                flag(t.line, "block2::RcBlock::new closure".to_owned());
            }
        } else if let Some(args) = other_rcblock_new(toks, i, &aliases) {
            let ok = closure_body_start(toks, args)
                .is_some_and(|body| starts_with_guard(toks, body, module));
            if !ok {
                flag(t.line, "block2::RcBlock::new closure".to_owned());
            }
        }
    }
    out
}

/// The names `RcBlock` is renamed to in this file (`use block2::RcBlock as B;`).
fn rcblock_aliases(toks: &[Token]) -> BTreeSet<String> {
    (0..toks.len())
        .filter(|&i| is_ident(toks, i, "RcBlock") && is_ident(toks, i + 1, "as"))
        .filter_map(|i| match tok_at(toks, i + 2) {
            Some(Tok::Ident(alias)) if alias != "_" => Some(alias.clone()),
            _ => None,
        })
        .collect()
}

/// The other forms of `RcBlock::new(` (Task 17): an alias (`B::new(`, `B::<T>::new(`) or the
/// qualified path `<RcBlock<T>>::new(` / `<block2::RcBlock>::new(` / `<::block2::RcBlock>::new(`,
/// of `RcBlock` or of an alias (`<B<T>>::new(`). The index after the `(`.
fn other_rcblock_new(toks: &[Token], i: usize, aliases: &BTreeSet<String>) -> Option<usize> {
    let Some(Tok::Ident(name)) = tok_at(toks, i) else {
        return None;
    };
    let after_new = |sep: usize| {
        (tok_at(toks, sep) == Some(&Tok::PathSep)
            && is_ident(toks, sep + 1, "new")
            && is_punct(toks, sep + 2, '('))
        .then_some(sep + 3)
    };
    let alias = aliases.contains(name) && !is_ident(toks, i.wrapping_sub(1), "as");
    if alias && let Some(args) = after_new(skip_turbofish(toks, i + 1)) {
        return Some(args);
    }
    if name != "RcBlock" && !alias {
        return None;
    }
    // `<` (`::`)? (block2 `::`)? `RcBlock` or an alias (`<T>`)? `>` `::new(`
    let close = skip_generic_args(toks, i + 1);
    if !is_punct(toks, close, '>') || is_punct(toks, close.wrapping_sub(1), '-') {
        return None;
    }
    // Back over the path before the name: `a::`, `::block2::` (a leading `::` is the root).
    let mut open = i.checked_sub(1)?;
    while tok_at(toks, open) == Some(&Tok::PathSep) {
        open = open.checked_sub(1)?;
        if matches!(tok_at(toks, open), Some(Tok::Ident(_))) {
            open = open.checked_sub(1)?;
        }
    }
    // The `<` opens a qualified path, not a type's arguments (`Vec::<RcBlock<T>>::new()`, `Vec<`).
    let opens_path = is_punct(toks, open, '<')
        && !matches!(
            open.checked_sub(1).and_then(|p| tok_at(toks, p)),
            Some(Tok::PathSep | Tok::Ident(_))
        );
    opens_path.then_some(())?;
    after_new(close + 1)
}

/// If `toks[k]` is the `<` of a type's arguments (`RcBlock<dyn Fn() -> u8>`), the index after its
/// closing `>`; otherwise `k`. The `>` of an `->` inside does not close it.
fn skip_generic_args(toks: &[Token], k: usize) -> usize {
    if !is_punct(toks, k, '<') {
        return k;
    }
    let mut depth = 0_usize;
    for j in k..toks.len() {
        if is_punct(toks, j, '<') {
            depth += 1;
        } else if is_punct(toks, j, '>') && !is_punct(toks, j.saturating_sub(1), '-') {
            depth -= 1;
            if depth == 0 {
                return j + 1;
            }
        }
    }
    k
}

// ---- ruling A: the lint tables -------------------------------------------------------------

/// The `rust` and `clippy` lint tables of one manifest, each lint as its level text.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LintTables {
    pub rust: BTreeMap<String, String>,
    pub clippy: BTreeMap<String, String>,
}

/// A lint's level as text: `deny`, or `deny (priority 1)` for the table form; the sub-table
/// form `[lints.clippy.x] level = "deny"` reads like the string form.
fn level_text(v: &toml::Value) -> String {
    let toml::Value::Table(t) = v else {
        return match v {
            toml::Value::String(s) => s.clone(),
            other => other.to_string(),
        };
    };
    let level = t.get("level").and_then(toml::Value::as_str);
    let priority = t.get("priority").and_then(toml::Value::as_integer);
    match (level, priority, t.len()) {
        (Some(level), None, 1) => level.to_owned(),
        (Some(level), Some(p), 2) => format!("{level} (priority {p})"),
        _ => v.to_string(),
    }
}

/// Read the lint tables of a manifest: `[workspace.lints.*]` of the root (`workspace`), or
/// `[lints.*]` of a crate. `[lints] workspace = true` leaves both tables empty.
pub fn lint_tables(manifest: &str, workspace: bool) -> Result<LintTables, String> {
    let doc: toml::Table = manifest
        .parse()
        .map_err(|e| format!("not valid TOML: {e}"))?;
    let lints = if workspace {
        doc.get("workspace").and_then(|w| w.get("lints"))
    } else {
        doc.get("lints")
    };
    let table = |name: &str| -> BTreeMap<String, String> {
        lints
            .and_then(|l| l.get(name))
            .and_then(toml::Value::as_table)
            .into_iter()
            .flatten()
            .map(|(k, v)| (k.clone(), level_text(v)))
            .collect()
    };
    Ok(LintTables {
        rust: table("rust"),
        clippy: table("clippy"),
    })
}

fn diff(
    krate: &str,
    table: &'static str,
    want: &BTreeMap<String, String>,
    got: &BTreeMap<String, String>,
    out: &mut Vec<Violation>,
) {
    let keys: BTreeSet<&String> = want.keys().chain(got.keys()).collect();
    for key in keys {
        let (w, g) = (want.get(key), got.get(key));
        if w != g {
            out.push(Violation::LintDrift {
                krate: krate.to_owned(),
                table,
                lint: key.clone(),
                expected: w.cloned(),
                found: g.cloned(),
            });
        }
    }
}

/// Rule 4: the root forbids `unsafe_code`; each unsafe crate repeats the root's clippy table plus
/// `undocumented_unsafe_blocks = "deny"` and sets `unsafe_code = "deny"` as its whole rust table.
pub fn check_lint_tables(
    workspace: &LintTables,
    crates: &[(String, LintTables)],
) -> Vec<Violation> {
    let mut out = Vec::new();
    let forbid = workspace.rust.get("unsafe_code");
    if forbid.map(String::as_str) != Some("forbid") {
        out.push(Violation::LintDrift {
            krate: "workspace".into(),
            table: "rust",
            lint: "unsafe_code".into(),
            expected: Some("forbid".into()),
            found: forbid.cloned(),
        });
    }
    let want_rust = BTreeMap::from([("unsafe_code".to_owned(), "deny".to_owned())]);
    let mut want_clippy = workspace.clippy.clone();
    want_clippy.insert("undocumented_unsafe_blocks".into(), "deny".into());
    for (name, t) in crates {
        diff(name, "rust", &want_rust, &t.rust, &mut out);
        diff(name, "clippy", &want_clippy, &t.clippy, &mut out);
    }
    out
}

/// One workspace member for rule 5: does its manifest say `[lints] workspace = true`?
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkspaceLints {
    pub krate: String,
    pub manifest: String,
    pub uses: bool,
}

/// Does `manifest` take the workspace's lints (`[lints] workspace = true`)?
pub fn uses_workspace_lints(manifest: &str) -> Result<bool, String> {
    let doc: toml::Table = manifest
        .parse()
        .map_err(|e| format!("not valid TOML: {e}"))?;
    Ok(doc
        .get("lints")
        .and_then(|l| l.get("workspace"))
        .and_then(toml::Value::as_bool)
        == Some(true))
}

/// Rule 5 (Task 17): every member but the unsafe crates (which repeat the tables, rule 4) takes the
/// workspace's lints.
pub fn check_workspace_lints(members: &[WorkspaceLints]) -> Vec<Violation> {
    members
        .iter()
        .filter(|m| !m.uses && !UNSAFE_ALLOWED.iter().any(|(k, _)| *k == m.krate))
        .map(|m| Violation::NoWorkspaceLints {
            krate: m.krate.clone(),
            manifest: m.manifest.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layers;

    fn krate(name: &str, src: &str) -> CrateSrc {
        CrateSrc {
            name: name.into(),
            files: vec![(
                PathBuf::from(format!("crates/{name}/src/lib.rs")),
                src.into(),
            )],
        }
    }

    fn mac(src: &str) -> Vec<Violation> {
        check(&[krate("emblem-sys-mac", src)])
    }

    fn wk(src: &str) -> Vec<Violation> {
        check(&[krate("emblem-web-wk", src)])
    }

    fn lines_of(v: &[Violation]) -> Vec<usize> {
        v.iter().map(Violation::line).collect()
    }

    // ---- rule 1: where unsafe may live -----------------------------------------------------

    #[test]
    fn unsafe_rejects_in_engine() {
        let src = "fn f() {\n    // SAFETY: a fine reason\n    unsafe { g() };\n}\n";
        let v = check(&[krate("emblem-engine", src)]);
        assert!(
            matches!(&v[..], [Violation::UnsafeOutsideAllowList { krate, line: 3, .. }] if krate == "emblem-engine"),
            "{v:?}"
        );
        let s = v[0].render();
        assert!(
            s.starts_with("verify[unsafe] FAIL crates/emblem-engine/src/lib.rs:3  "),
            "{s}"
        );
        assert!(
            s.contains("emblem-sys-mac") && s.contains("emblem-web-wk"),
            "{s}"
        );
        assert!(s.contains("\n  fix:"), "{s}");
        // every other crate of the table is just as strict, whatever the form
        for (name, _) in layers::TABLE {
            if UNSAFE_ALLOWED.iter().any(|(k, _)| k == name) {
                continue;
            }
            for form in [
                "unsafe fn f() {}",
                "unsafe impl Send for X {}",
                "#[unsafe(no_mangle)] fn g() {}",
            ] {
                let v = check(&[krate(name, form)]);
                assert!(
                    matches!(&v[..], [Violation::UnsafeOutsideAllowList { .. }]),
                    "{name}: {form}: {v:?}"
                );
            }
        }
        // the two allowed crates are not flagged for the keyword itself
        assert!(mac(src).is_empty());
        assert!(wk(src).is_empty());
    }

    #[test]
    fn unsafe_in_comments_strings_and_identifiers_is_ignored() {
        let src = "\
//! The word unsafe { } in a doc.
/// unsafe fn in a doc comment
// unsafe impl in a comment
/* unsafe { } */
const A: &str = \"unsafe { g() }\";
const B: &str = r#\"unsafe fn\"#;
#![allow(unsafe_code)]
fn f(unsafe_flag: bool, my_unsafe: u8) {}
";
        assert!(check(&[krate("emblem-engine", src)]).is_empty());
    }

    #[test]
    fn every_file_of_a_crate_is_scanned() {
        let c = CrateSrc {
            name: "emblem-engine".into(),
            files: vec![
                (
                    PathBuf::from("crates/emblem-engine/src/lib.rs"),
                    "fn a() {}".into(),
                ),
                (
                    PathBuf::from("crates/emblem-engine/tests/t.rs"),
                    "\nunsafe fn b() {}".into(),
                ),
            ],
        };
        let v = check(&[c]);
        assert_eq!(v.len(), 1, "{v:?}");
        assert!(v[0].render().contains("crates/emblem-engine/tests/t.rs:2"));
    }

    // ---- rule 2: the SAFETY comment --------------------------------------------------------

    #[test]
    fn unsafe_requires_safety_comment() {
        for (form, what) in [
            ("let x = unsafe { g() };", "block"),
            ("unsafe fn f() {}", "fn"),
            ("pub unsafe fn f() {}", "fn"),
            ("pub(crate) unsafe extern \"C\" fn f() {}", "fn"),
            ("unsafe impl Send for X {}", "impl"),
            ("unsafe trait T {}", "trait"),
            ("unsafe extern \"C\" { fn f(); }", "extern block"),
        ] {
            // the guard rule is not the point here: keep extern fns out of this loop's way
            let bare = format!("fn pad() {{}}\n{form}\n");
            let v = mac(&bare);
            assert!(
                v.iter().any(
                    |v| matches!(v, Violation::MissingSafety { line: 2, form: f, .. } if *f == what)
                ),
                "{form}: {v:?}"
            );
            let ok = format!("fn pad() {{}}\n// SAFETY: documented\n{form}\n");
            let v = mac(&ok);
            assert!(
                !v.iter()
                    .any(|v| matches!(v, Violation::MissingSafety { .. })),
                "{form}: {v:?}"
            );
        }
    }

    #[test]
    fn missing_safety_is_rendered_with_a_fix() {
        let v = mac("\n\nlet x = unsafe { g() };\n");
        let s = v[0].render();
        assert!(
            s.starts_with("verify[unsafe] FAIL crates/emblem-sys-mac/src/lib.rs:3  "),
            "{s}"
        );
        assert!(s.contains("// SAFETY:"), "{s}");
        assert!(s.contains("\n  fix:"), "{s}");
    }

    #[test]
    fn safety_comment_must_sit_directly_above() {
        // the comment is two lines up
        assert_eq!(lines_of(&mac("// SAFETY: x\n\nunsafe { g() };\n")), [3]);
        assert_eq!(
            lines_of(&mac("// SAFETY: x\nlet a = 1;\nunsafe { g() };\n")),
            [3]
        );
        // a trailing comment on a code line is not a comment line
        assert_eq!(
            lines_of(&mac("let a = 1; // SAFETY: x\nunsafe { g() };\n")),
            [2]
        );
        // the same line does not count either
        assert_eq!(lines_of(&mac("unsafe { g() }; // SAFETY: x\n")), [1]);
        // a block comment does not count
        assert_eq!(lines_of(&mac("/* SAFETY: x */\nunsafe { g() };\n")), [2]);
        // the marker is `SAFETY:`, upper case, with a colon
        for bad in [
            "// safety: x",
            "// SAFETY x",
            "// this is safe",
            "// UNSAFE: x",
        ] {
            assert_eq!(
                lines_of(&mac(&format!("{bad}\nunsafe {{ g() }};\n"))),
                [2],
                "{bad}"
            );
        }
        // an outer doc comment is documentation, not the justification
        assert_eq!(
            lines_of(&mac("/// # Safety\n/// caller checks\nunsafe fn f() {}\n")),
            [3]
        );
    }

    #[test]
    fn a_comment_block_that_starts_with_safety_counts() {
        let src = "\
fn f() {
    // SAFETY: initWithFrame:configuration: is the designated initializer;
    // `this` is a fresh allocation and the config outlives the call.
    unsafe { g() };
    // SAFETY: one line
    unsafe { h() };
    // Not the marker line itself,
    // SAFETY: but later in the same comment block
    unsafe { i() };
}
";
        assert!(mac(src).is_empty(), "{:?}", mac(src));
        // a doc comment may precede the SAFETY line
        assert!(mac("/// Docs.\n// SAFETY: x\nunsafe fn f() {}\n").is_empty());
        // but a blank line ends the block
        assert_eq!(
            lines_of(&mac("// SAFETY: x\n\n// other\nunsafe { g() };\n")),
            [4]
        );
    }

    /// rustfmt puts `unsafe { .. }` of a long `let` on the next line; clippy's
    /// `undocumented_unsafe_blocks` accepts the comment above the `let`, and so does the gate.
    /// This is the exact shape of spikes/p0-host/src/main.rs.
    #[test]
    fn safety_above_enclosing_let_ok() {
        let spike = "\
fn f() {
    let RawWindowHandle::AppKit(appkit) = raw else {
        panic!(\"expected an AppKit window handle, got {raw:?}\");
    };
    // SAFETY: on macOS GPUI hands out its GPUIView (an NSView subclass, a subview of the
    // window's contentView) as `ns_view`. It lives as long as the window; we retain it.
    let gpui_view: Retained<NSView> =
        unsafe { Retained::retain(appkit.ns_view.as_ptr().cast::<NSView>()) }
            .expect(\"non-null ns_view\");
    let ns_window = gpui_view.window();
}
";
        assert!(mac(spike).is_empty(), "{:?}", mac(spike));
        // other statements that hold the unsafe block
        for ok in [
            "// SAFETY: x\nlet v = foo(\n    a,\n    unsafe { b() },\n);\n",
            "// SAFETY: x\nlet v: u8 =\n    unsafe { b() };\n",
            "// SAFETY: x\nreturn\n    unsafe { b() };\n",
            "// SAFETY: x\nfoo.bar()\n    .baz(unsafe { b() });\n",
            "// SAFETY: x\nlet v = Foo { a: 1 }\n    .bar(unsafe { b() });\n",
            "fn f() {\n    let a = 1;\n    // SAFETY: x\n    let v =\n        unsafe { b() };\n}\n",
        ] {
            assert!(mac(ok).is_empty(), "{ok}: {:?}", mac(ok));
        }
        // an unrelated statement between the comment and the unsafe block: still a finding
        assert_eq!(
            lines_of(&mac(
                "// SAFETY: x\nlet a = 1;\nlet b =\n    unsafe { g() };\n"
            )),
            [4]
        );
        assert_eq!(
            lines_of(&mac("// SAFETY: x\nfoo();\nunsafe { g() };\n")),
            [3]
        );
        // a block boundary also ends the statement: the comment is above the fn, not the block
        assert_eq!(
            lines_of(&mac("// SAFETY: x\nfn f() {\n    unsafe { g() };\n}\n")),
            [3]
        );
        assert_eq!(
            lines_of(&mac(
                "fn f() {\n    // SAFETY: x\n    foo(|| {\n        bar();\n        unsafe { g() }\n    });\n}\n"
            )),
            [5]
        );
        // the comment must still end directly above the statement
        assert_eq!(
            lines_of(&mac("// SAFETY: x\n\nlet v =\n    unsafe { g() };\n")),
            [4]
        );
    }

    /// An attribute between the `// SAFETY:` comment and `unsafe fn` / `unsafe impl` is fine
    /// (clippy accepts it too).
    #[test]
    fn safety_with_attribute_between_ok() {
        for ok in [
            "// SAFETY: x\n#[allow(unsafe_code)]\nunsafe impl Send for X {}\n",
            "// SAFETY: x\n#[inline]\nunsafe fn f() {}\n",
            "// SAFETY: x\n#[inline]\n#[must_use]\npub unsafe fn f() {}\n",
            "// SAFETY: x\n#[cfg(target_os = \"macos\")]\nunsafe impl Sync for X {}\n",
            "// SAFETY: x\n// more\n#[allow(unsafe_code)]\n#[doc = \"d\"]\nunsafe trait T {}\n",
            "struct S;\n// SAFETY: x\n#[allow(unsafe_code)]\nunsafe impl Send for S {}\n",
            "// SAFETY: x\n#[unsafe(no_mangle)]\nextern \"C\" fn f() { trampoline::guard(\"f\", || ()) }\n",
        ] {
            assert!(
                !mac(ok)
                    .iter()
                    .any(|v| matches!(v, Violation::MissingSafety { .. })),
                "{ok}: {:?}",
                mac(ok)
            );
        }
        // a comment above the attribute and the attribute above `unsafe`: the old layout too
        assert!(mac("#[inline]\n// SAFETY: x\nunsafe fn f() {}\n").is_empty());
        // an unrelated item between the comment and the attribute: a finding
        assert_eq!(
            lines_of(&mac(
                "// SAFETY: x\nfn other() {}\n#[inline]\nunsafe fn f() {}\n"
            )),
            [4]
        );
        assert_eq!(
            lines_of(&mac(
                "// SAFETY: x\nstruct S;\n#[allow(unsafe_code)]\nunsafe impl Send for S {}\n"
            )),
            [4]
        );
        // no comment at all
        assert_eq!(lines_of(&mac("#[inline]\nunsafe fn f() {}\n")), [2]);
    }

    /// `RcBlock::<dyn Fn()>::new(` and `guard::<T>(` are the same calls with explicit types.
    #[test]
    fn turbofish_forms_are_seen() {
        let good = "\
fn f() {
    let a = block2::RcBlock::<dyn Fn()>::new(|| trampoline::guard(\"a\", || ()));
    let b = RcBlock::<dyn Fn(i32) -> i32>::new(move |x| { trampoline::guard(\"b\", || x) });
    let c = RcBlock::<dyn Fn(Option<Vec<u8>>)>::new(|v| trampoline::guard::<()>(\"c\", || drop(v)));
}
extern \"C\" fn cb() { trampoline::guard::<u8>(\"cb\", || 1); }
";
        assert!(mac(good).is_empty(), "{:?}", mac(good));
        let v = mac("fn f() {\n    let a = RcBlock::<dyn Fn()>::new(|| work());\n}\n");
        assert!(
            matches!(&v[..], [Violation::MissingGuard { line: 2, .. }]),
            "{v:?}"
        );
        let v =
            mac("fn f() {\n    let a = block2::RcBlock::<dyn Fn(i32) -> i32>::new(handler);\n}\n");
        assert!(
            matches!(&v[..], [Violation::MissingGuard { line: 2, .. }]),
            "{v:?}"
        );
        let v = mac("extern \"C\" fn cb() { work::<u8>(); }\n");
        assert_eq!(lines_of(&v), [1], "{v:?}");
        // web-wk
        assert!(wk("fn f() { RcBlock::<dyn Fn()>::new(|| wk::guard(\"a\", || ())); }").is_empty());
        assert_eq!(
            wk("fn f() { RcBlock::<dyn Fn()>::new(|| work()); }").len(),
            1
        );
    }

    #[test]
    fn two_unsafe_blocks_on_one_line_share_the_comment_above() {
        assert!(
            mac("// SAFETY: both\nlet (a, b) = (unsafe { f() }, unsafe { g() });\n").is_empty()
        );
    }

    #[test]
    fn attributes_and_pointer_types_need_no_safety_comment() {
        let src = "\
#[unsafe(no_mangle)]
#[unsafe(export_name = \"x\")]
static X: u8 = 0;
struct S { cb: unsafe extern \"C\" fn(i32), cb2: Option<unsafe fn(u8)> }
";
        assert!(mac(src).is_empty(), "{:?}", mac(src));
    }

    // ---- rule 3: the trampoline guard ------------------------------------------------------

    #[test]
    fn unsafe_requires_trampoline_in_extern_c() {
        // sys-mac: `trampoline::guard(` first
        let good = "\
pub extern \"C\" fn cb(x: i32) -> i32 {
    // the guard comes first; comments do not count
    trampoline::guard(\"cb\", || x)
}
extern \"C\" fn cb2() { crate::trampoline::guard(\"cb2\", || ()) }
// SAFETY: called by C with a valid pointer
unsafe extern \"C\" fn cb3(p: *mut u8) {
    trampoline::guard(\"cb3\", || ())
}
impl S {
    extern \"C\" fn cb4(&self) { trampoline::guard(\"cb4\", || ()); }
}
";
        assert!(mac(good).is_empty(), "{:?}", mac(good));

        // no guard
        let v = mac("extern \"C\" fn cb() {\n    do_it();\n}\n");
        assert!(
            matches!(&v[..], [Violation::MissingGuard { krate, line: 1, expected: Some(e), .. }] if krate == "emblem-sys-mac" && *e == "trampoline::guard("),
            "{v:?}"
        );
        let s = v[0].render();
        assert!(
            s.starts_with("verify[unsafe] FAIL crates/emblem-sys-mac/src/lib.rs:1  "),
            "{s}"
        );
        assert!(s.contains("trampoline::guard("), "{s}");
        assert!(s.contains("\n  fix:"), "{s}");
        // guard not first
        let v =
            mac("extern \"C\" fn cb() {\n    let a = 1;\n    trampoline::guard(\"cb\", || a)\n}\n");
        assert_eq!(lines_of(&v), [1], "{v:?}");
        // the other crate's guard does not count
        let v = mac("extern \"C\" fn cb() { wk::guard(\"cb\", || ()) }\n");
        assert_eq!(lines_of(&v), [1], "{v:?}");
        // a helper that merely mentions the guard later in the name does not count
        let v = mac("extern \"C\" fn cb() { my_trampoline::guard(\"cb\", || ()) }\n");
        assert_eq!(lines_of(&v), [1], "{v:?}");
        let v = mac("extern \"C\" fn cb() { trampoline::guarded(\"cb\") }\n");
        assert_eq!(lines_of(&v), [1], "{v:?}");
        // unsafe extern fn without a guard
        let v = mac("// SAFETY: x\nunsafe extern \"C\" fn cb() { do_it(); }\n");
        assert!(
            matches!(&v[..], [Violation::MissingGuard { line: 2, .. }]),
            "{v:?}"
        );
    }

    #[test]
    fn web_wk_uses_its_own_guard() {
        assert!(wk("extern \"C\" fn cb() { wk::guard(\"cb\", || ()) }\n").is_empty());
        let v = wk("extern \"C\" fn cb() { trampoline::guard(\"cb\", || ()) }\n");
        assert!(
            matches!(&v[..], [Violation::MissingGuard { krate, expected: Some(e), .. }] if krate == "emblem-web-wk" && *e == "wk::guard("),
            "{v:?}"
        );
    }

    #[test]
    fn extern_c_fn_outside_the_unsafe_crates_has_no_guard_to_use() {
        let v = check(&[krate(
            "emblem-engine",
            "extern \"C\" fn cb() { trampoline::guard(\"cb\", || ()) }\n",
        )]);
        assert!(
            matches!(&v[..], [Violation::MissingGuard { krate, expected: None, .. }] if krate == "emblem-engine"),
            "{v:?}"
        );
        assert!(v[0].render().contains("emblem-sys-mac"));
    }

    #[test]
    fn extern_declarations_and_pointer_types_are_not_callbacks() {
        let src = "\
extern crate alloc;
unsafe extern \"C\" { pub fn f(cb: extern \"C\" fn(i32)); }
type Cb = extern \"C\" fn(i32) -> i32;
struct S { cb: Option<extern \"C\" fn(*mut u8)> }
extern \"Rust\" fn rust_abi() {}
";
        // the `unsafe extern` block still needs its SAFETY line; nothing else is flagged
        let v = mac(src);
        assert!(
            matches!(&v[..], [Violation::MissingSafety { line: 2, .. }]),
            "{v:?}"
        );
    }

    #[test]
    fn rcblock_closure_bodies_start_with_the_guard() {
        let good = "\
fn f() {
    let a = block2::RcBlock::new(move |x: i32| {
        trampoline::guard(\"a\", || x)
    });
    let b = RcBlock::new(|| trampoline::guard(\"b\", || ()));
    let c = block2::RcBlock::new(move |a: i32, b: i32| -> i32 { trampoline::guard(\"c\", || a + b) });
    let d = RcBlock::new(|(a, b): (i32, i32)| { crate::trampoline::guard(\"d\", || a + b) });
}
";
        assert!(mac(good).is_empty(), "{:?}", mac(good));
        for (bad, line) in [
            (
                "fn f() {\n    let a = RcBlock::new(move |x: i32| {\n        work(x)\n    });\n}\n",
                2,
            ),
            (
                "fn f() {\n    let a = block2::RcBlock::new(|| work());\n}\n",
                2,
            ),
            (
                "fn f() {\n    let a = RcBlock::new(|| {\n        let y = 1;\n        trampoline::guard(\"a\", || y)\n    });\n}\n",
                2,
            ),
            ("fn f() {\n    let a = RcBlock::new(handler);\n}\n", 2),
            (
                "fn f() {\n    let a = RcBlock::new(|| wk::guard(\"a\", || ()));\n}\n",
                2,
            ),
        ] {
            let v = mac(bad);
            assert!(
                matches!(&v[..], [Violation::MissingGuard { line: l, .. }] if *l == line),
                "{bad}: {v:?}"
            );
        }
        // web-wk: wk::guard
        assert!(wk("fn f() { let a = RcBlock::new(|| wk::guard(\"a\", || ())); }").is_empty());
        assert_eq!(
            wk("fn f() { let a = RcBlock::new(|| trampoline::guard(\"a\", || ())); }").len(),
            1
        );
    }

    /// Task 17: an `RcBlock` renamed by `use .. as` (`B::new(`), and the qualified path form
    /// `<RcBlock<..>>::new(` (also `<block2::RcBlock>::new(`), are the same calls.
    #[test]
    fn aliased_and_qualified_rcblock_forms_are_seen() {
        let good = "\
use block2::RcBlock as B;
use block2::{RcBlock as Blk};
fn f() {
    let a = B::new(|| trampoline::guard(\"a\", || ()));
    let b = Blk::<dyn Fn()>::new(move || trampoline::guard(\"b\", || ()));
    let c = <RcBlock<dyn Fn(i32) -> i32>>::new(|x| trampoline::guard(\"c\", || x));
    let d = <block2::RcBlock<dyn Fn()>>::new(|| trampoline::guard(\"d\", || ()));
    let e = <RcBlock>::new(|| trampoline::guard(\"e\", || ()));
}
";
        assert!(mac(good).is_empty(), "{:?}", mac(good));
        for (bad, line) in [
            (
                "use block2::RcBlock as B;\nfn f() {\n    let a = B::new(|| work());\n}\n",
                3,
            ),
            (
                "use block2::{RcBlock as Blk};\nfn f() {\n    let a = Blk::<dyn Fn()>::new(handler);\n}\n",
                3,
            ),
            (
                "fn f() {\n    let c = <RcBlock<dyn Fn(i32) -> i32>>::new(|x| work(x));\n}\n",
                2,
            ),
            (
                "fn f() {\n    let d = <block2::RcBlock<dyn Fn()>>::new(|| work());\n}\n",
                2,
            ),
            ("fn f() {\n    let e = <RcBlock>::new(handler);\n}\n", 2),
        ] {
            let v = mac(bad);
            assert!(
                matches!(&v[..], [Violation::MissingGuard { line: l, .. }] if *l == line),
                "{bad}: {v:?}"
            );
        }
        // web-wk, with its own guard.
        assert!(
            wk("use block2::RcBlock as B;\nfn f() { B::new(|| wk::guard(\"a\", || ())); }")
                .is_empty()
        );
        assert_eq!(
            wk("fn f() { <RcBlock<dyn Fn()>>::new(|| work()); }").len(),
            1
        );
        // A list of blocks is not a block.
        assert!(mac("fn f() { let v = Vec::<RcBlock<dyn Fn()>>::new(); }").is_empty());
        // Only an alias of `RcBlock` counts: another `use .. as` is not a block.
        assert!(mac("use std::rc::Rc as B;\nfn f() { B::new(|| work()); }").is_empty());
    }

    /// Task 17a fix round 1 (m-1): the qualified form with a leading root (`<::block2::RcBlock<T>>`)
    /// and the qualified form of an alias (`<B>::new`, `<B<T>>::new`).
    #[test]
    fn rooted_and_aliased_qualified_rcblock_forms_are_seen() {
        let good = "\
use block2::RcBlock as B;
fn f() {
    let a = <::block2::RcBlock<dyn Fn()>>::new(|| trampoline::guard(\"a\", || ()));
    let b = <B>::new(|| trampoline::guard(\"b\", || ()));
    let c = <B<dyn Fn()>>::new(|| trampoline::guard(\"c\", || ()));
}
";
        assert!(mac(good).is_empty(), "{:?}", mac(good));
        for (bad, line) in [
            (
                "fn f() {\n    let a = <::block2::RcBlock<dyn Fn()>>::new(|| work());\n}\n",
                2,
            ),
            (
                "use block2::RcBlock as B;\nfn f() {\n    let b = <B>::new(|| work());\n}\n",
                3,
            ),
            (
                "use block2::RcBlock as B;\nfn f() {\n    let c = <B<dyn Fn()>>::new(handler);\n}\n",
                3,
            ),
        ] {
            let v = mac(bad);
            assert!(
                matches!(&v[..], [Violation::MissingGuard { line: l, .. }] if *l == line),
                "{bad}: {v:?}"
            );
        }
        // Look-alikes: a list of aliased blocks, and a qualified path of another type.
        assert!(
            mac("use block2::RcBlock as B;\nfn f() { let v = Vec::<B<dyn Fn()>>::new(); let w = <::std::rc::Rc<u8>>::new(1); }")
                .is_empty()
        );
    }

    #[test]
    fn rcblock_in_comments_and_strings_is_ignored() {
        assert!(
            mac("// RcBlock::new(|| work())\nconst S: &str = \"RcBlock::new(|| work())\";\n")
                .is_empty()
        );
        // an unrelated `new` is not a block
        assert!(mac("fn f() { let a = Rc::new(|| work()); Block::new(1); }").is_empty());
    }

    // ---- ruling A: the three lint tables ---------------------------------------------------

    fn tables(rust: &[(&str, &str)], clippy: &[(&str, &str)]) -> LintTables {
        let map = |rows: &[(&str, &str)]| {
            rows.iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect()
        };
        LintTables {
            rust: map(rust),
            clippy: map(clippy),
        }
    }

    const ROOT_CLIPPY: &[(&str, &str)] = &[
        ("unwrap_used", "deny"),
        ("expect_used", "deny"),
        ("panic", "deny"),
        ("todo", "deny"),
        ("unimplemented", "deny"),
        ("unreachable", "deny"),
        ("dbg_macro", "deny"),
        ("as_conversions", "deny"),
    ];

    fn root() -> LintTables {
        tables(&[("unsafe_code", "forbid")], ROOT_CLIPPY)
    }

    fn crate_clippy() -> Vec<(&'static str, &'static str)> {
        let mut v = ROOT_CLIPPY.to_vec();
        v.push(("undocumented_unsafe_blocks", "deny"));
        v
    }

    fn good_crate() -> LintTables {
        tables(&[("unsafe_code", "deny")], &crate_clippy())
    }

    fn drift(root: &LintTables, a: LintTables) -> Vec<Violation> {
        check_lint_tables(
            root,
            &[
                ("emblem-sys-mac".into(), a),
                ("emblem-web-wk".into(), good_crate()),
            ],
        )
    }

    #[test]
    fn unsafe_lint_tables_agree() {
        // the tables as committed: no finding
        let v = check_lint_tables(
            &root(),
            &[
                ("emblem-sys-mac".into(), good_crate()),
                ("emblem-web-wk".into(), good_crate()),
            ],
        );
        assert!(v.is_empty(), "{v:?}");

        // a clippy lint missing from the crate
        let mut t = good_crate();
        t.clippy.remove("panic");
        let v = drift(&root(), t);
        assert!(
            matches!(&v[..], [Violation::LintDrift { krate, table: "clippy", lint, expected: Some(e), found: None }] if krate == "emblem-sys-mac" && lint == "panic" && e == "deny"),
            "{v:?}"
        );
        let s = v[0].render();
        assert!(
            s.starts_with("verify[unsafe] FAIL crates/emblem-sys-mac/Cargo.toml"),
            "{s}"
        );
        assert!(
            s.contains("panic") && s.contains("deny") && s.contains("absent"),
            "{s}"
        );
        assert!(s.contains("\n  fix:"), "{s}");

        // a clippy lint weakened in the crate
        let mut t = good_crate();
        t.clippy.insert("unwrap_used".into(), "warn".into());
        let v = drift(&root(), t);
        assert!(
            matches!(&v[..], [Violation::LintDrift { lint, expected: Some(e), found: Some(f), .. }] if lint == "unwrap_used" && e == "deny" && f == "warn"),
            "{v:?}"
        );

        // an extra clippy lint in the crate
        let mut t = good_crate();
        t.clippy.insert("pedantic".into(), "warn".into());
        let v = drift(&root(), t);
        assert!(
            matches!(&v[..], [Violation::LintDrift { lint, expected: None, found: Some(_), .. }] if lint == "pedantic"),
            "{v:?}"
        );

        // undocumented_unsafe_blocks missing, or not deny
        let mut t = good_crate();
        t.clippy.remove("undocumented_unsafe_blocks");
        let v = drift(&root(), t);
        assert!(
            matches!(&v[..], [Violation::LintDrift { lint, found: None, .. }] if lint == "undocumented_unsafe_blocks"),
            "{v:?}"
        );
        let mut t = good_crate();
        t.clippy
            .insert("undocumented_unsafe_blocks".into(), "warn".into());
        let v = drift(&root(), t);
        assert!(
            matches!(&v[..], [Violation::LintDrift { lint, found: Some(f), .. }] if lint == "undocumented_unsafe_blocks" && f == "warn"),
            "{v:?}"
        );

        // [lints.rust]: forbid (cannot be lowered by the module's allow), allow, missing, extra
        for (value, found) in [("forbid", Some("forbid")), ("allow", Some("allow"))] {
            let mut t = good_crate();
            t.rust.insert("unsafe_code".into(), value.into());
            let v = drift(&root(), t);
            assert!(
                matches!(&v[..], [Violation::LintDrift { table: "rust", lint, expected: Some(e), found: f, .. }] if lint == "unsafe_code" && e == "deny" && f.as_deref() == found),
                "{value}: {v:?}"
            );
        }
        let mut t = good_crate();
        t.rust.clear();
        let v = drift(&root(), t);
        assert!(
            matches!(
                &v[..],
                [Violation::LintDrift {
                    table: "rust",
                    found: None,
                    ..
                }]
            ),
            "{v:?}"
        );
        let mut t = good_crate();
        t.rust.insert("unused_must_use".into(), "deny".into());
        let v = drift(&root(), t);
        assert!(
            matches!(&v[..], [Violation::LintDrift { table: "rust", lint, expected: None, .. }] if lint == "unused_must_use"),
            "{v:?}"
        );

        // the root table moves and the crates do not: both crates drift
        let mut r = root();
        r.clippy.insert("print_stdout".into(), "deny".into());
        let v = check_lint_tables(
            &r,
            &[
                ("emblem-sys-mac".into(), good_crate()),
                ("emblem-web-wk".into(), good_crate()),
            ],
        );
        assert_eq!(v.len(), 2, "{v:?}");
        assert!(v.iter().all(|v| matches!(v, Violation::LintDrift { lint, found: None, .. } if lint == "print_stdout")));

        // the root no longer forbids unsafe
        let mut r = root();
        r.rust.insert("unsafe_code".into(), "deny".into());
        let v = check_lint_tables(
            &r,
            &[
                ("emblem-sys-mac".into(), good_crate()),
                ("emblem-web-wk".into(), good_crate()),
            ],
        );
        assert!(
            matches!(&v[..], [Violation::LintDrift { krate, table: "rust", expected: Some(e), found: Some(f), .. }] if krate == "workspace" && e == "forbid" && f == "deny"),
            "{v:?}"
        );
        assert!(v[0].render().contains("Cargo.toml"));
    }

    /// Task 17: every member but the two unsafe crates takes the workspace's lints
    /// (`[lints] workspace = true`), so no crate can quietly drop a deny lint.
    #[test]
    fn every_member_but_the_unsafe_crates_uses_the_workspace_lints() {
        assert_eq!(
            uses_workspace_lints("[lints]\nworkspace = true\n"),
            Ok(true)
        );
        assert_eq!(uses_workspace_lints("[package]\nname = \"x\"\n"), Ok(false));
        assert_eq!(
            uses_workspace_lints("[lints]\nworkspace = false\n"),
            Ok(false)
        );
        assert_eq!(
            uses_workspace_lints("[lints.clippy]\nunwrap_used = \"deny\"\n"),
            Ok(false)
        );
        assert!(uses_workspace_lints("not toml [").is_err());
        let member = |name: &str, uses: bool| WorkspaceLints {
            krate: name.to_owned(),
            manifest: format!("crates/{name}/Cargo.toml"),
            uses,
        };
        let v = check_workspace_lints(&[
            member("emblem-domain", false),
            member("emblem-engine", true),
            member("emblem-sys-mac", false),
            member("emblem-web-wk", false),
        ]);
        assert!(
            matches!(&v[..], [Violation::NoWorkspaceLints { krate, .. }] if krate == "emblem-domain"),
            "{v:?}"
        );
        let s = v[0].render();
        assert!(
            s.starts_with("verify[unsafe] FAIL crates/emblem-domain/Cargo.toml  "),
            "{s}"
        );
        assert!(
            s.contains("workspace = true") && s.contains("\n  fix:"),
            "{s}"
        );
        assert_eq!(v[0].line(), 0);
        assert!(check_workspace_lints(&[member("emblem", true), member("xtask", true)]).is_empty());
    }

    #[test]
    fn lint_tables_are_read_from_manifests() {
        let ws = r#"
[workspace]
members = ["crates/*"]

[workspace.lints.rust]
unsafe_code = "forbid"

[workspace.lints.clippy]
unwrap_used = "deny"
panic = { level = "deny", priority = 0 }
"#;
        let t = lint_tables(ws, true).unwrap();
        assert_eq!(
            t.rust.get("unsafe_code").map(String::as_str),
            Some("forbid")
        );
        assert_eq!(
            t.clippy.get("unwrap_used").map(String::as_str),
            Some("deny")
        );
        assert_eq!(
            t.clippy.get("panic").map(String::as_str),
            Some("deny (priority 0)")
        );

        let krate = r#"
[package]
name = "emblem-sys-mac"

[lints.rust]
unsafe_code = "deny"

[lints.clippy.unwrap_used]
level = "deny"
"#;
        let t = lint_tables(krate, false).unwrap();
        assert_eq!(t.rust.get("unsafe_code").map(String::as_str), Some("deny"));
        // the sub-table form reads like the string form
        assert_eq!(
            t.clippy.get("unwrap_used").map(String::as_str),
            Some("deny")
        );

        // `[lints] workspace = true` leaves no table of its own
        let t = lint_tables(
            "[package]\nname = \"x\"\n[lints]\nworkspace = true\n",
            false,
        )
        .unwrap();
        assert!(t.rust.is_empty() && t.clippy.is_empty());
        assert!(
            lint_tables("[package]\nname = \"x\"\n", false)
                .unwrap()
                .rust
                .is_empty()
        );
        assert!(lint_tables("not toml [", false).is_err());
    }

    #[test]
    fn allow_list_rows_have_reasons_and_guards() {
        for (k, reason) in UNSAFE_ALLOWED {
            assert!(!reason.is_empty(), "{k}");
            assert!(GUARDS.iter().any(|(g, _)| g == k), "{k} needs a guard row");
            assert!(layers::classify(k).is_some(), "{k} is not in layers::TABLE");
        }
        assert_eq!(
            GUARDS,
            &[
                ("emblem-sys-mac", "trampoline"),
                ("emblem-web-wk", "wk"),
                ("emblem-sys-win", "trampoline"),
                ("emblem-web-wv2", "wv"),
            ]
        );
        let names: Vec<&str> = UNSAFE_ALLOWED.iter().map(|(k, _)| *k).collect();
        assert_eq!(
            names,
            [
                "emblem-sys-mac",
                "emblem-web-wk",
                "emblem-sys-win",
                "emblem-web-wv2"
            ]
        );
    }
}
