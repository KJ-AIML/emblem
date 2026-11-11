//! Hide anything (the Curtain, F7): the rules a person made to hide a piece of a page for good,
//! one list per site.
//!
//! - A **rule** is a CSS selector, a short label (what the person saw: the tag and a few words)
//!   and the time it was made. The selector is the only part that ever reaches a page, as CSS, so
//!   it is held to a small **whitelist grammar** (`validate_selector`), not to a list of bad
//!   characters:
//!
//!   ```text
//!   selector := compound ( sep compound )*        at most 12 compounds, 512 bytes
//!   sep      := " " | ">"                          one space, or a bare `>`
//!   compound := tag? ( "#" ident | "." ident | ":nth-of-type(" N ")" )*   (names something)
//!   tag      := [A-Za-z][A-Za-z0-9-]*
//!   ident    := "-"? [A-Za-z_] [A-Za-z0-9_-]*      ASCII only
//!   N        := 1 .. 999, no leading zero
//!   ```
//!
//!   No backslash escape, quote, attribute selector, comma, `{ } ; @ ( )` (except in
//!   `:nth-of-type(N)`), `*`, `+`, `~`, `/*`, `url(`, control character or non-ASCII letter can
//!   be in a selector that passes, so nothing a page, a store row or a script says can end the
//!   rule early, add a rule of its own or pull in a resource. Every compound must name something
//!   (a tag, an id or a class): `:nth-of-type(1)` alone is refused wherever it is, since WebKit
//!   matches it on `html`, `head` and `body` as well as on every first of its kind. A selector
//!   whose last compound has the tag `html`, `body` or `head` is refused too: hiding the page
//!   itself would blank it for good.
//!   The validator is one linear pass over the bytes (no recursion, no allocation) and looks at
//!   the length first, so a huge input costs nothing.
//!   The one function is used on every path a selector enters: the picker's answer, a row read
//!   from the store, a rule about to be added.
//! - A **host** is the page's own host, as `host_of` reads it: lower case, without port or
//!   brackets, `www.` and bare being two hosts. Only `http` and `https` pages have one.
//! - **Caps:** 200 rules per host, 1,000 hosts, a selector of 512 bytes, a label of 80 characters,
//!   a stored row of 256 KiB, and a sheet of 128 KiB (`css_of`).
//! - **The sheet** is one rule per selector, `SEL{display:none!important}`, never a comma list: a
//!   selector a browser cannot read cannot cancel the others. A rule outside the grammar never
//!   reaches it, whatever put the rule in the list.
//! - **The stored row** of a host is `{"rules": [...]}` (`encode_row`). `read_row` reads one that
//!   may be damaged or hostile: a row over the cap or not JSON of that shape is `Unusable` (the
//!   store sets that row aside alone); a row that reads but holds a rule outside the grammar, a
//!   duplicate, a long label or more than 200 rules is `Repaired` (the bad rules dropped, the
//!   label cut, the first 200 kept) and the store keeps the original bytes next to it.
//!
//! Pure: no clock, no I/O. The commands, the store and the web engine call it.

use std::collections::{BTreeMap, BTreeSet};

use emblem_primitives::{Millis, ReplyId, SiteUrl};
use serde::{Deserialize, Serialize};

/// At most this many rules for one host.
pub const MAX_RULES_PER_HOST: usize = 200;
/// At most this many hosts with rules.
pub const MAX_HOSTS: usize = 1_000;
/// The longest selector, in bytes (the grammar is ASCII, so also in characters).
pub const MAX_SELECTOR_CHARS: usize = 512;
/// The most compounds in a selector.
pub const MAX_COMPOUNDS: usize = 12;
/// The longest label, in characters.
pub const MAX_LABEL_CHARS: usize = 80;
/// The largest `N` of `:nth-of-type(N)`.
pub const MAX_NTH: u32 = 999;
/// The most bytes of a sheet (`css_of`): the 200 longest rules fit (200 × 539 = 107,800).
pub const MAX_CSS_BYTES: usize = 128 * 1024;
/// The largest stored row of a host: 200 rules of 512 + 80 characters (3 bytes each at worst) is
/// about 160 KB.
pub const MAX_ROW_BYTES: usize = 256 * 1024;
/// The longest host, in bytes (DNS).
const MAX_HOST_BYTES: usize = 253;
/// What every rule of a sheet says.
const DECLARATION: &str = "{display:none!important}\n";

/// Why a selector is not in the grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectorError {
    Empty,
    /// Over `MAX_SELECTOR_CHARS`.
    TooLong,
    /// Over `MAX_COMPOUNDS`.
    TooManyCompounds,
    /// Not the grammar.
    Syntax,
    /// The last compound is `html`, `body` or `head`.
    PageItself,
}

impl SelectorError {
    /// A sentence for the person.
    pub fn text(self) -> &'static str {
        match self {
            SelectorError::Empty => "that selector is empty",
            SelectorError::TooLong => "that selector is too long",
            SelectorError::TooManyCompounds => "that selector is too deep",
            SelectorError::Syntax => "that selector is not one Emblem can use",
            SelectorError::PageItself => "the page itself cannot be hidden",
        }
    }
}

/// One thing hidden on a site.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HiddenRule {
    /// What to hide (the grammar above).
    pub selector: String,
    /// What the person saw, for the list: plain text, one line, at most 80 characters.
    pub label: String,
    /// When it was made.
    pub at: Millis,
}

/// Why a rule cannot be added.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AddError {
    /// Not a host a rule can be kept for (`valid_host`).
    BadHost,
    BadSelector(SelectorError),
    /// The host has `MAX_RULES_PER_HOST` rules.
    HostFull,
    /// `MAX_HOSTS` hosts have rules, and this is another one.
    TooManyHosts,
    /// The host already hides this selector.
    Duplicate,
}

impl AddError {
    /// A sentence for the person.
    pub fn text(self) -> &'static str {
        match self {
            AddError::BadHost => "this site cannot keep hidden items",
            AddError::BadSelector(why) => why.text(),
            AddError::HostFull => "this site already has the most hidden items it can keep",
            AddError::TooManyHosts => "Emblem keeps hidden items for a limited number of sites",
            AddError::Duplicate => "that is already hidden on this site",
        }
    }
}

/// Why a rule cannot be removed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoveError {
    NoSuchHost,
    /// The list moved: the rule at that index is not the one named.
    Stale,
}

/// Is `host` a host a rule is kept for: 1 to 253 bytes of `[a-z0-9._-]`, not starting with a dot,
/// a hyphen or ending in a dot? (A page's host as `host_of` reads it always is, or has no host.
/// `_` is in: a URL's host may hold it, and some intranets and services use it.)
pub fn valid_host(host: &str) -> bool {
    !host.is_empty()
        && host.len() <= MAX_HOST_BYTES
        && host.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-' || b == b'_'
        })
        && !host.starts_with(['.', '-'])
        && !host.ends_with('.')
        && !host.contains("..")
}

/// The host a rule for the page `url` belongs to: `http` and `https` pages only, the host in
/// lower case, no port, no brackets (an IPv6 page has none), `www.` kept. `None` for any other
/// page.
pub fn host_of(url: &SiteUrl) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https") {
        return None;
    }
    let host = url.host_str()?.to_ascii_lowercase();
    valid_host(&host).then_some(host)
}

/// Is `selector` in the grammar (see the module docs)? One pass, no recursion.
pub fn validate_selector(selector: &str) -> Result<(), SelectorError> {
    // The length first: nothing below runs on a long input.
    if selector.len() > MAX_SELECTOR_CHARS {
        return Err(SelectorError::TooLong);
    }
    if selector.is_empty() {
        return Err(SelectorError::Empty);
    }
    let bytes = selector.as_bytes();
    let mut at = 0_usize;
    let mut compounds = 0_usize;
    // The tag of the last compound, if it has one: what the selector hides is an element of it.
    let mut last_tag: Option<(usize, usize)>;
    loop {
        let (next, tag) = compound(bytes, at).ok_or(SelectorError::Syntax)?;
        compounds = compounds.saturating_add(1);
        last_tag = tag;
        at = next;
        if at == bytes.len() {
            break;
        }
        // A separator: one space or a bare `>`, and then another compound.
        match bytes.get(at) {
            Some(b' ' | b'>') => at = at.saturating_add(1),
            _ => return Err(SelectorError::Syntax),
        }
        if at == bytes.len() {
            return Err(SelectorError::Syntax);
        }
    }
    if compounds > MAX_COMPOUNDS {
        return Err(SelectorError::TooManyCompounds);
    }
    if let Some((from, to)) = last_tag
        && let Some(tag) = selector.get(from..to)
        && ["html", "body", "head"]
            .iter()
            .any(|page| tag.eq_ignore_ascii_case(page))
    {
        return Err(SelectorError::PageItself);
    }
    Ok(())
}

/// Reads one compound at `at`: an optional tag, then any of `#ident`, `.ident`,
/// `:nth-of-type(N)`, and it must **name** something: a tag, an id or a class. A compound that is
/// only `:nth-of-type(N)` is not one (WebKit matches `:nth-of-type(1)` on `html`, `head`, `body` and
/// every first of its kind, so it would hide the page). `Some((end, tag_span))` or `None` when it is
/// not one.
fn compound(bytes: &[u8], at: usize) -> Option<(usize, Option<(usize, usize)>)> {
    let mut i = at;
    let mut tag = None;
    if bytes.get(i).is_some_and(u8::is_ascii_alphabetic) {
        let start = i;
        while bytes
            .get(i)
            .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'-')
        {
            i = i.saturating_add(1);
        }
        tag = Some((start, i));
    }
    let mut named = tag.is_some();
    loop {
        match bytes.get(i) {
            Some(b'#' | b'.') => {
                i = ident(bytes, i.saturating_add(1))?;
                named = true;
            }
            Some(b':') => {
                i = nth_of_type(bytes, i)?;
            }
            _ => break,
        }
    }
    named.then_some((i, tag))
}

/// Reads an identifier at `at`: an optional `-`, a letter or `_`, then letters, digits, `_` and
/// `-`. Returns where it ends.
fn ident(bytes: &[u8], at: usize) -> Option<usize> {
    let mut i = at;
    if bytes.get(i) == Some(&b'-') {
        i = i.saturating_add(1);
    }
    if !bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
    {
        return None;
    }
    i = i.saturating_add(1);
    while bytes
        .get(i)
        .is_some_and(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
    {
        i = i.saturating_add(1);
    }
    Some(i)
}

/// Reads `:nth-of-type(N)` at `at` (N from 1 to `MAX_NTH`, no leading zero). Returns where it ends.
fn nth_of_type(bytes: &[u8], at: usize) -> Option<usize> {
    const OPEN: &[u8] = b":nth-of-type(";
    let digits_at = at.checked_add(OPEN.len())?;
    if bytes.get(at..digits_at)? != OPEN {
        return None;
    }
    let mut i = digits_at;
    let mut n = 0_u32;
    while let Some(d) = bytes.get(i).filter(|b| b.is_ascii_digit()) {
        // Three digits at most: 999 is the cap, so this never overflows.
        if i.saturating_sub(digits_at) >= 3 {
            return None;
        }
        n = n * 10 + u32::from(d.saturating_sub(b'0'));
        i = i.saturating_add(1);
    }
    let first_is_zero = bytes.get(digits_at) == Some(&b'0');
    if i == digits_at || first_is_zero || n == 0 || n > MAX_NTH {
        return None;
    }
    (bytes.get(i) == Some(&b')')).then(|| i.saturating_add(1))
}

/// A label as the list shows it: control and formatting characters (line breaks, NUL, bidi
/// controls, zero-width characters) become spaces, runs of white space become one space, the ends
/// are trimmed, and it is cut to `MAX_LABEL_CHARS` characters. Plain text: markup is not read.
pub fn clean_label(raw: &str) -> String {
    let mut out = String::new();
    let mut chars = 0_usize;
    let mut gap = false;
    for c in raw.chars() {
        let blank = c.is_whitespace() || c.is_control() || is_format_char(c);
        if blank {
            gap = !out.is_empty();
            continue;
        }
        if gap {
            if chars >= MAX_LABEL_CHARS {
                break;
            }
            out.push(' ');
            chars = chars.saturating_add(1);
            gap = false;
        }
        if chars >= MAX_LABEL_CHARS {
            break;
        }
        out.push(c);
        chars = chars.saturating_add(1);
    }
    out.truncate(out.trim_end().len());
    out
}

/// Characters that draw nothing or reorder what is drawn: zero-width and joiner characters, line
/// and paragraph separators, bidi embeddings, overrides and isolates, the invisible operators and
/// the byte order mark.
fn is_format_char(c: char) -> bool {
    matches!(c,
        '\u{200b}'..='\u{200f}'
        | '\u{2028}'..='\u{202e}'
        | '\u{2060}'..='\u{2064}'
        | '\u{2066}'..='\u{2069}'
        | '\u{feff}')
}

/// The sheet for `rules`: one `SEL{display:none!important}` per rule, in order, a line each. A rule
/// whose selector is not in the grammar is left out. It stops before the rule that would take it
/// past `MAX_CSS_BYTES`.
pub fn css_of(rules: &[HiddenRule]) -> String {
    let mut css = String::new();
    for rule in rules {
        if validate_selector(&rule.selector).is_err() {
            continue;
        }
        let len = rule.selector.len().saturating_add(DECLARATION.len());
        if css.len().saturating_add(len) > MAX_CSS_BYTES {
            break;
        }
        css.push_str(&rule.selector);
        css.push_str(DECLARATION);
    }
    css
}

/// An element pick in progress on a tab (`curtain.pick`): what the answer must still match to be
/// used. Runtime only, never written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PendingPick {
    /// Names the pick: the reply the pick waits on, and what the picker in the page sends back.
    pub token: ReplyId,
    /// The host of the page when the pick began: the rule belongs to it.
    pub host: String,
    /// `Tab::navs` of the tab when the pick began: another page is another pick.
    pub navs: u32,
}

/// The hidden rules of every site: the person's own, as the store has them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Curtain {
    by_host: BTreeMap<String, Vec<HiddenRule>>,
}

/// How the row of one host read (`read_row`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowRead {
    /// As written: these rules.
    Clean(Vec<HiddenRule>),
    /// It read, but needed mending: these rules are what is left. The original is worth keeping.
    Repaired(Vec<HiddenRule>),
    /// Not a row: set it aside, alone.
    Unusable,
}

/// The shape of a stored row.
#[derive(Serialize, Deserialize)]
struct Row {
    rules: Vec<HiddenRule>,
}

/// The stored bytes of a host's `rules` (JSON), or `None` when they would be over
/// `MAX_ROW_BYTES` (the next read would set them aside).
pub fn encode_row(rules: &[HiddenRule]) -> Option<Vec<u8>> {
    #[derive(Serialize)]
    struct RowRef<'a> {
        rules: &'a [HiddenRule],
    }
    let bytes = serde_json::to_vec(&RowRef { rules }).ok()?;
    (bytes.len() <= MAX_ROW_BYTES).then_some(bytes)
}

/// Reads the stored row of `host` (see the module docs).
pub fn read_row(host: &str, bytes: &[u8]) -> RowRead {
    // The size first: a row over the cap is never parsed.
    if !valid_host(host) || bytes.len() > MAX_ROW_BYTES {
        return RowRead::Unusable;
    }
    let Ok(row) = serde_json::from_slice::<Row>(bytes) else {
        return RowRead::Unusable;
    };
    let read = row.rules.len();
    let mut kept: Vec<HiddenRule> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut mended = false;
    for mut rule in row.rules {
        if kept.len() >= MAX_RULES_PER_HOST {
            mended = true;
            break;
        }
        if validate_selector(&rule.selector).is_err() || !seen.insert(rule.selector.clone()) {
            mended = true;
            continue;
        }
        let label = clean_label(&rule.label);
        if label != rule.label {
            mended = true;
            rule.label = label;
        }
        kept.push(rule);
    }
    if mended || kept.len() != read {
        RowRead::Repaired(kept)
    } else {
        RowRead::Clean(kept)
    }
}

impl Curtain {
    /// The rules of `host`, oldest first (none for a host with none).
    pub fn rules(&self, host: &str) -> &[HiddenRule] {
        self.by_host.get(host).map_or(&[], Vec::as_slice)
    }

    /// Every host that has rules, in order, with them.
    pub fn hosts(&self) -> impl Iterator<Item = (&str, &[HiddenRule])> {
        self.by_host.iter().map(|(h, r)| (h.as_str(), r.as_slice()))
    }

    /// How many hosts have rules.
    pub fn host_count(&self) -> usize {
        self.by_host.len()
    }

    /// How many rules there are in all.
    pub fn rule_count(&self) -> usize {
        self.by_host.values().map(Vec::len).sum()
    }

    /// Is there nothing hidden anywhere?
    pub fn is_empty(&self) -> bool {
        self.by_host.is_empty()
    }

    /// Would a rule with `selector` be accepted for `host`? The same checks `add` makes, in the
    /// order a person should hear them: a command asks first, so it can say why before it emits.
    pub fn check_add(&self, host: &str, selector: &str) -> Result<(), AddError> {
        if !valid_host(host) {
            return Err(AddError::BadHost);
        }
        validate_selector(selector).map_err(AddError::BadSelector)?;
        let rules = self.rules(host);
        if rules.iter().any(|r| r.selector == selector) {
            return Err(AddError::Duplicate);
        }
        if rules.len() >= MAX_RULES_PER_HOST {
            return Err(AddError::HostFull);
        }
        if rules.is_empty() && self.by_host.len() >= MAX_HOSTS {
            return Err(AddError::TooManyHosts);
        }
        Ok(())
    }

    /// Adds `rule` to `host`'s list (after the others), its label cleaned. Nothing changes on an
    /// error.
    pub fn add(&mut self, host: &str, mut rule: HiddenRule) -> Result<(), AddError> {
        self.check_add(host, &rule.selector)?;
        rule.label = clean_label(&rule.label);
        self.by_host.entry(host.to_owned()).or_default().push(rule);
        Ok(())
    }

    /// Removes the rule at `index` of `host`, if its selector is `selector` (the list may have
    /// moved since the person saw it: a stale index never removes another rule). The last rule of a
    /// host takes the host with it.
    pub fn remove(
        &mut self,
        host: &str,
        index: usize,
        selector: &str,
    ) -> Result<HiddenRule, RemoveError> {
        let rules = self.by_host.get_mut(host).ok_or(RemoveError::NoSuchHost)?;
        if rules.get(index).map(|r| r.selector.as_str()) != Some(selector) {
            return Err(RemoveError::Stale);
        }
        let gone = rules.remove(index);
        if rules.is_empty() {
            self.by_host.remove(host);
        }
        Ok(gone)
    }

    /// Replaces the rules of `host` with `rules` (as the store read them); none removes the host.
    /// Not checked: the store's reader (`read_row`) has done it. An empty or invalid host is
    /// ignored.
    pub fn set_host(&mut self, host: &str, rules: Vec<HiddenRule>) {
        if !valid_host(host) {
            return;
        }
        if rules.is_empty() {
            self.by_host.remove(host);
        } else {
            self.by_host.insert(host.to_owned(), rules);
        }
    }

    /// The curtain the store's rows make: at most `MAX_HOSTS` hosts, in the order given (a row
    /// with no rules is none). The hosts past the cap are returned, left out.
    pub fn from_rows(rows: Vec<(String, Vec<HiddenRule>)>) -> (Curtain, Vec<String>) {
        let mut curtain = Curtain::default();
        let mut left_out = Vec::new();
        for (host, rules) in rows {
            if rules.is_empty() {
                continue;
            }
            if curtain.by_host.len() >= MAX_HOSTS {
                left_out.push(host);
            } else {
                curtain.set_host(&host, rules);
            }
        }
        (curtain, left_out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bad(s: &str) -> bool {
        validate_selector(s).is_err()
    }

    #[test]
    fn selector_validation_rejects_injection() {
        // The plan's forbidden characters, one case each.
        for s in [
            "a{color:red}",
            "a}",
            "a;b",
            "@import 'x'",
            "a@b",
            "div#x{display:block}",
            "div{}",
            "div;",
            "div:not(.a)",
            "div url(x)",
            "a url(http://x)",
            // Every other construct the grammar leaves out, one each.
            "a\\62 ",        // backslash escape
            "a.b\\:c",       // backslash in a class
            "a[href]",       // attribute selector
            "a[href=\"x\"]", // attribute with quotes
            "a\"b",          // double quote
            "a'b",           // single quote
            "a,b",           // comma list
            "a\nb",          // newline
            "a\rb",          // carriage return
            "a\0b",          // NUL
            "a\tb",          // tab
            "*",             // universal
            "a *",           // universal as a compound
            "a+b",           // adjacent sibling
            "a~b",           // general sibling
            "a b > ",        // dangling combinator
            "> a",           // leading combinator
            " a",            // leading space
            "a ",            // trailing space
            "a  b",          // two spaces
            "a > b",         // spaced child combinator (one canonical spelling: `a>b`)
            "a>>b",          // doubled combinator
            "a/*x*/b",       // comment
            "/*",            // comment opener
            "a:hover",       // another pseudo-class
            "a::before",     // pseudo-element
            "a:nth-child(2)",
            "a:nth-of-type(0)",
            "a:nth-of-type(1000)",
            "a:nth-of-type(05)",
            "a:nth-of-type(-1)",
            "a:nth-of-type(2n)",
            "a:nth-of-type()",
            "a:nth-of-type(2",
            "a:nth-of-type(2))",
            // A compound that names nothing (no tag, id or class) is `:nth-of-type(N)` alone, which
            // WebKit matches on html, head, body and every first of its kind: refused anywhere.
            ":nth-of-type(1)",
            ":nth-of-type(2)",
            ":nth-of-type(1):nth-of-type(2)",
            "div>:nth-of-type(1)",
            "div > :nth-of-type(1)",
            ".a :nth-of-type(2)",
            "p :nth-of-type(1)",
            ":nth-of-type(1)>div",
            ":nth-of-type(1)>:nth-of-type(1)",
            "html>:nth-of-type(1)",
            "body>:nth-of-type(3)",
            ".",
            "#",
            ".9a",
            "#9a",
            ".-",
            ".-9",
            "a..b",
            "a#",
            "a.b.",
            "_x",
            "-x",
            "é",
            ".é",
            "a\u{202e}b",
            "a\u{2028}b",
            "",
        ] {
            assert!(bad(s), "{s:?} must be rejected");
        }
    }

    #[test]
    fn selector_validation_accepts_the_grammar() {
        for s in [
            "div",
            "#main",
            ".ad",
            "div.ad",
            "div#main.ad.wide",
            "#a>.b",
            "main>div:nth-of-type(2)>p",
            "body>div:nth-of-type(3)>ul>li:nth-of-type(12)",
            ".a .b",
            "a.b-c_d9",
            "my-element",
            ".-x",
            "#_x",
            "div:nth-of-type(1)",
            "div:nth-of-type(999)",
            "svg>foreignObject",
            "div>p:nth-of-type(2)",
            ".a:nth-of-type(2)",
            "#a:nth-of-type(1)",
            ".a :nth-of-type(2).b",
            ":nth-of-type(1).a",
            "DIV.Ad",
        ] {
            assert_eq!(validate_selector(s), Ok(()), "{s:?}");
        }
    }

    #[test]
    fn selector_limits_are_exact() {
        let long = |n: usize| format!("#{}", "a".repeat(n - 1));
        assert_eq!(validate_selector(&long(MAX_SELECTOR_CHARS)), Ok(()));
        assert_eq!(
            validate_selector(&long(MAX_SELECTOR_CHARS + 1)),
            Err(SelectorError::TooLong)
        );
        // A huge input is refused on its length, before it is read.
        assert_eq!(
            validate_selector(&"a".repeat(10_000_000)),
            Err(SelectorError::TooLong)
        );
        let chain = |n: usize| vec!["a"; n].join(">");
        assert_eq!(validate_selector(&chain(MAX_COMPOUNDS)), Ok(()));
        assert_eq!(
            validate_selector(&chain(MAX_COMPOUNDS + 1)),
            Err(SelectorError::TooManyCompounds)
        );
        let spaced = vec!["a"; MAX_COMPOUNDS + 1].join(" ");
        assert_eq!(
            validate_selector(&spaced),
            Err(SelectorError::TooManyCompounds)
        );
        assert_eq!(validate_selector(""), Err(SelectorError::Empty));
    }

    #[test]
    fn the_page_itself_cannot_be_hidden() {
        for s in [
            "html",
            "body",
            "head",
            "HTML",
            "Body",
            "div>body",
            "body.dark",
            "body#x",
            "body:nth-of-type(1)",
            "html>body",
            "div body",
            "#a>html",
        ] {
            assert_eq!(
                validate_selector(s),
                Err(SelectorError::PageItself),
                "{s:?}"
            );
        }
        // `:root` is outside the grammar (a different error, still a refusal).
        assert!(bad(":root"));
        // A page's parts are fine, and so is a chain that merely starts at the body.
        for s in [
            "body>div",
            "body>main",
            "html>body>div",
            "bodyguard",
            "header",
        ] {
            assert_eq!(validate_selector(s), Ok(()), "{s:?}");
        }
    }

    fn rule(selector: &str) -> HiddenRule {
        HiddenRule {
            selector: selector.to_owned(),
            label: String::new(),
            at: Millis(1),
        }
    }

    #[test]
    fn css_is_one_rule_per_selector() {
        let rules = vec![rule("#a"), rule("div.b>p:nth-of-type(2)")];
        assert_eq!(
            css_of(&rules),
            "#a{display:none!important}\ndiv.b>p:nth-of-type(2){display:none!important}\n"
        );
        assert_eq!(css_of(&[]), "");
        // A comma never joins two selectors: one bad one cannot cancel the others.
        assert!(!css_of(&rules).contains(','));
        // A rule that is not in the grammar never reaches a sheet, whatever put it there.
        let evil = vec![rule("a{}b"), rule("#ok"), rule("x;y")];
        assert_eq!(css_of(&evil), "#ok{display:none!important}\n");
    }

    #[test]
    fn css_has_a_total_size_cap() {
        let many: Vec<HiddenRule> = (0..MAX_RULES_PER_HOST * 3)
            .map(|n| rule(&format!("#{}{n}", "x".repeat(500))))
            .collect();
        let css = css_of(&many);
        assert!(css.len() <= MAX_CSS_BYTES, "{}", css.len());
        // It stops at a whole rule, never in the middle of one.
        assert!(css.ends_with("{display:none!important}\n"));
        assert!(!css.is_empty());
    }

    #[test]
    fn rules_capped_per_host() {
        let mut c = Curtain::default();
        for n in 0..MAX_RULES_PER_HOST {
            assert_eq!(c.add("a.test", rule(&format!("#r{n}"))), Ok(()), "{n}");
        }
        assert_eq!(c.rules("a.test").len(), MAX_RULES_PER_HOST);
        // The 201st is refused and nothing changes.
        let before = c.clone();
        assert_eq!(c.add("a.test", rule("#one-more")), Err(AddError::HostFull));
        assert_eq!(c, before);
        assert_eq!(c.check_add("a.test", "#one-more"), Err(AddError::HostFull));
        // Another host has its own 200.
        assert_eq!(c.add("b.test", rule("#r0")), Ok(()));
    }

    #[test]
    fn hosts_are_capped_in_total() {
        let mut c = Curtain::default();
        for n in 0..MAX_HOSTS {
            assert_eq!(c.add(&format!("h{n}.test"), rule("#x")), Ok(()), "{n}");
        }
        assert_eq!(c.host_count(), MAX_HOSTS);
        let before = c.clone();
        assert_eq!(
            c.add("one-more.test", rule("#x")),
            Err(AddError::TooManyHosts)
        );
        assert_eq!(c, before);
        // A host that is already there may still take a rule.
        assert_eq!(c.add("h0.test", rule("#y")), Ok(()));
    }

    #[test]
    fn a_duplicate_selector_for_a_host_is_refused_not_stored_twice() {
        let mut c = Curtain::default();
        assert_eq!(c.add("a.test", rule("#x")), Ok(()));
        assert_eq!(c.add("a.test", rule("#x")), Err(AddError::Duplicate));
        assert_eq!(c.rules("a.test").len(), 1);
        // The same selector on another host is another rule.
        assert_eq!(c.add("b.test", rule("#x")), Ok(()));
    }

    #[test]
    fn add_validates_the_host_and_the_selector() {
        let mut c = Curtain::default();
        for host in ["", "A.test", "a b", "a/b", "a:80", "[::1]", ".a", "é.test"] {
            assert_eq!(c.add(host, rule("#x")), Err(AddError::BadHost), "{host:?}");
        }
        assert_eq!(
            c.add("a.test", rule("a{}")),
            Err(AddError::BadSelector(SelectorError::Syntax))
        );
        assert_eq!(
            c.add("a.test", rule("body")),
            Err(AddError::BadSelector(SelectorError::PageItself))
        );
        assert!(c.rules("a.test").is_empty());
        assert_eq!(c.host_count(), 0);
    }

    #[test]
    fn remove_checks_the_index_and_the_selector() {
        let mut c = Curtain::default();
        for s in ["#a", "#b", "#c"] {
            c.add("a.test", rule(s)).unwrap();
        }
        // A stale index (the list moved) never removes another rule.
        assert_eq!(c.remove("a.test", 1, "#c"), Err(RemoveError::Stale));
        assert_eq!(c.remove("a.test", 9, "#c"), Err(RemoveError::Stale));
        assert_eq!(c.rules("a.test").len(), 3);
        assert_eq!(c.remove("a.test", 1, "#b").unwrap().selector, "#b");
        assert_eq!(
            c.rules("a.test")
                .iter()
                .map(|r| &*r.selector)
                .collect::<Vec<_>>(),
            ["#a", "#c"]
        );
        assert_eq!(c.remove("nope.test", 0, "#a"), Err(RemoveError::NoSuchHost));
        // The last rule of a host takes the host with it.
        c.remove("a.test", 0, "#a").unwrap();
        c.remove("a.test", 0, "#c").unwrap();
        assert_eq!(c.host_count(), 0);
    }

    #[test]
    fn labels_are_one_plain_line_of_at_most_80_characters() {
        assert_eq!(clean_label("  Sign   up \n now\t"), "Sign up now");
        assert_eq!(clean_label("a\u{0}b\u{7}c"), "a b c");
        assert_eq!(clean_label("x\u{202e}y\u{200b}z\u{2028}w"), "x y z w");
        assert_eq!(clean_label(""), "");
        let long = "é".repeat(200);
        assert_eq!(clean_label(&long).chars().count(), MAX_LABEL_CHARS);
        // Markup stays text: nothing is removed or interpreted.
        assert_eq!(clean_label("<b>hi</b>"), "<b>hi</b>");
    }

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    #[test]
    fn a_page_s_host_is_exact_lower_case_and_without_port() {
        assert_eq!(
            host_of(&url("https://Example.COM/a?b#c")).as_deref(),
            Some("example.com")
        );
        assert_eq!(
            host_of(&url("http://example.com:8080/")).as_deref(),
            Some("example.com")
        );
        // `www.` is another host.
        assert_eq!(
            host_of(&url("https://www.example.com/")).as_deref(),
            Some("www.example.com")
        );
        assert_eq!(
            host_of(&url("http://127.0.0.1:3000/")).as_deref(),
            Some("127.0.0.1")
        );
        assert_eq!(
            host_of(&url("http://localhost/")).as_deref(),
            Some("localhost")
        );
        // No host to speak of: no curtain.
        for s in ["about:blank", "emblem://history", "http://[::1]:80/"] {
            assert_eq!(host_of(&url(s)), None, "{s}");
        }
        // Task 13 carry-over (Task 17): a host with `_` (allowed in a URL's host, and used by
        // some intranets and services) has a curtain too.
        assert_eq!(
            host_of(&url("https://My_Host.example/")).as_deref(),
            Some("my_host.example")
        );
        assert!(valid_host("_dmarc.example"));
        for bad in ["a b.example", "a/b", "a..b", ".a", "a.", "-a", "A.example"] {
            assert!(!valid_host(bad), "{bad}");
        }
    }

    // ---- the stored row ----------------------------------------------------------------------

    fn row_json(rules: &[(&str, &str)]) -> Vec<u8> {
        let items: Vec<String> = rules
            .iter()
            .map(|(s, l)| format!(r#"{{"selector":"{s}","label":"{l}","at":5}}"#))
            .collect();
        format!(r#"{{"rules":[{}]}}"#, items.join(",")).into_bytes()
    }

    #[test]
    fn a_row_round_trips() {
        let rules = vec![
            rule("#a"),
            HiddenRule {
                selector: "div>p".into(),
                label: "p Hello".into(),
                at: Millis(9),
            },
        ];
        let bytes = encode_row(&rules).unwrap();
        assert!(bytes.len() <= MAX_ROW_BYTES);
        assert_eq!(read_row("a.test", &bytes), RowRead::Clean(rules));
    }

    #[test]
    fn a_row_that_cannot_be_read_is_unusable_and_alone() {
        for (host, bytes) in [
            ("a.test", &b"not json"[..]),
            ("a.test", &b"{}"[..]),
            ("a.test", &br#"{"rules":"x"}"#[..]),
            ("a.test", &br#"{"rules":[{"selector":1}]}"#[..]),
            ("a.test", &b"[]"[..]),
            ("", &br#"{"rules":[]}"#[..]),
            ("A.TEST", &br#"{"rules":[]}"#[..]),
            ("a b", &br#"{"rules":[]}"#[..]),
        ] {
            assert_eq!(
                read_row(host, bytes),
                RowRead::Unusable,
                "{host:?} {:?}",
                String::from_utf8_lossy(bytes)
            );
        }
        // Over the row cap it is not even parsed.
        let mut big = row_json(&[("#a", "x")]);
        big.resize(MAX_ROW_BYTES + 1, b' ');
        assert_eq!(read_row("a.test", &big), RowRead::Unusable);
    }

    #[test]
    fn a_row_with_a_rule_outside_the_grammar_is_repaired_by_dropping_that_rule() {
        let bytes = row_json(&[
            ("#a", "ok"),
            ("a{x}", "evil"),
            ("#b", "ok"),
            ("body", "page"),
        ]);
        let RowRead::Repaired(rules) = read_row("a.test", &bytes) else {
            panic!("expected a repair");
        };
        assert_eq!(
            rules.iter().map(|r| &*r.selector).collect::<Vec<_>>(),
            ["#a", "#b"]
        );
    }

    #[test]
    fn a_row_over_the_rule_cap_is_cut_to_its_first_200_valid_rules() {
        let many: Vec<(String, String)> = (0..300)
            .map(|n| (format!("#r{n}"), String::new()))
            .collect();
        let refs: Vec<(&str, &str)> = many.iter().map(|(a, b)| (a.as_str(), b.as_str())).collect();
        let RowRead::Repaired(rules) = read_row("a.test", &row_json(&refs)) else {
            panic!("expected a repair");
        };
        assert_eq!(rules.len(), MAX_RULES_PER_HOST);
        assert_eq!(rules[0].selector, "#r0");
        assert_eq!(rules[MAX_RULES_PER_HOST - 1].selector, "#r199");
    }

    #[test]
    fn a_row_with_a_long_label_or_a_duplicate_is_repaired() {
        let long = "w".repeat(200);
        let bytes = row_json(&[("#a", &long), ("#a", "again")]);
        let RowRead::Repaired(rules) = read_row("a.test", &bytes) else {
            panic!("expected a repair");
        };
        assert_eq!(rules.len(), 1);
        assert_eq!(rules[0].label.chars().count(), MAX_LABEL_CHARS);
    }

    #[test]
    fn a_row_whose_rules_are_all_bad_repairs_to_nothing() {
        assert_eq!(
            read_row("a.test", &row_json(&[("a{}", "x")])),
            RowRead::Repaired(vec![])
        );
        assert_eq!(read_row("a.test", &row_json(&[])), RowRead::Clean(vec![]));
    }

    #[test]
    fn a_curtain_is_built_from_rows_capped_by_hosts() {
        let rows: Vec<(String, Vec<HiddenRule>)> = (0..MAX_HOSTS + 5)
            .map(|n| (format!("h{n:04}.test"), vec![rule("#x")]))
            .collect();
        let (curtain, left_out) = Curtain::from_rows(rows);
        assert_eq!(curtain.host_count(), MAX_HOSTS);
        assert_eq!(left_out.len(), 5);
        assert_eq!(left_out[0], "h1000.test");
    }

    #[test]
    fn whatever_is_accepted_is_made_of_safe_bytes_only() {
        // A deterministic spread of strings over the characters that matter: whatever passes may be
        // written into a sheet, so it must hold nothing that could end a rule or start another
        // thing. (The validator is also run on every string for panics: it must never.)
        let alphabet: Vec<char> = "ab-_9 >#.:(){};@\"'\\,*+~[]/\n\0\t=!|&url\u{e9}\u{202e}"
            .chars()
            .collect();
        let mut seed: u64 = 0x9e37_79b9_7f4a_7c15;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let mut accepted = 0_u32;
        for _ in 0..200_000 {
            let len = usize::try_from(next() % 24).unwrap_or(0);
            let s: String = (0..len)
                .map(|_| alphabet[usize::try_from(next()).unwrap_or(0) % alphabet.len()])
                .collect();
            if validate_selector(&s).is_ok() {
                accepted += 1;
                for b in s.bytes() {
                    assert!(
                        b.is_ascii_alphanumeric() || b"-_ >#.:()".contains(&b),
                        "{s:?} has {b:#x}"
                    );
                }
                // A parenthesis only ever belongs to :nth-of-type(N).
                let opens = s.matches('(').count();
                assert_eq!(opens, s.matches(":nth-of-type(").count(), "{s:?}");
                assert_eq!(opens, s.matches(')').count(), "{s:?}");
                assert!(!s.contains("url("), "{s:?}");
                // Every compound names something: starts with a tag, or holds an id or a class.
                for compound in s.split([' ', '>']) {
                    assert!(
                        compound.starts_with(|c: char| c.is_ascii_alphabetic())
                            || compound.contains(['#', '.']),
                        "{s:?}: `{compound}` names nothing"
                    );
                }
            }
        }
        // The spread does reach accepted selectors (the test is not vacuous).
        assert!(accepted > 100, "{accepted}");
    }

    #[test]
    fn no_spelling_of_tokens_makes_a_compound_that_names_nothing() {
        // Strings made of the grammar's own pieces, in every order the generator likes: whatever is
        // accepted has a tag, an id or a class in every compound, and never hides the page itself.
        let tokens = [
            "div",
            "p",
            "html",
            "body",
            "head",
            ".a",
            ".b-c",
            "#x",
            "#y_1",
            ":nth-of-type(1)",
            ":nth-of-type(2)",
            ":nth-of-type(999)",
            " ",
            ">",
            "a",
            "-",
        ];
        let mut seed: u64 = 0x2545_f491_4f6c_dd1d;
        let mut next = move || {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        let (mut accepted, mut nameless_refused) = (0_u32, 0_u32);
        for _ in 0..200_000 {
            let len = usize::try_from(next() % 8).unwrap_or(0) + 1;
            let s: String = (0..len)
                .map(|_| tokens[usize::try_from(next()).unwrap_or(0) % tokens.len()])
                .collect();
            match validate_selector(&s) {
                Ok(()) => {
                    accepted += 1;
                    for compound in s.split([' ', '>']) {
                        assert!(
                            compound.starts_with(|c: char| c.is_ascii_alphabetic())
                                || compound.contains(['#', '.']),
                            "{s:?}: `{compound}` names nothing"
                        );
                    }
                    let last = s.split([' ', '>']).next_back().unwrap_or("");
                    let tag: String = last
                        .chars()
                        .take_while(|c| c.is_ascii_alphanumeric() || *c == '-')
                        .collect();
                    assert!(
                        !["html", "body", "head"]
                            .iter()
                            .any(|p| tag.eq_ignore_ascii_case(p)),
                        "{s:?}"
                    );
                }
                Err(_) if s.contains(":nth-of-type(") => nameless_refused += 1,
                Err(_) => {}
            }
        }
        // Neither side is vacuous.
        assert!(
            accepted > 1_000 && nameless_refused > 1_000,
            "{accepted} {nameless_refused}"
        );
    }
}
