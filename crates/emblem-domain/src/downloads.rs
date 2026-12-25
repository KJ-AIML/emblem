//! Downloads (F8): where a file lands, under which name, and the list the downloads page shows.
//!
//! - `sanitize` makes a file name out of what a server or a page suggested (a
//!   `Content-Disposition` filename, an `<a download>` name): any path is stripped (only the part
//!   after the last `/` or `\` is kept), and so are `:`, control and bidi characters, leading
//!   dots and blanks; the name is cut to `MAX_NAME_BYTES` on a character boundary (the extension
//!   kept when it is short), and an empty result is `FALLBACK_NAME`.
//! - `destination(dir, suggested, exists)` is the path in `dir` the file goes to: the sanitised
//!   name, or `name (2).ext`, `name (3).ext`, ... the first that `exists` says is free. It never
//!   picks a path that exists and never leaves `dir`. Pure: the probe is the caller's (web-wk
//!   asks the file system), so this module has no `std::fs`.
//! - `Downloads` is the list: the entries by id, and which ids may have a row on disk
//!   (`written`). A private tab's download is never written (R4); it is listed only while it
//!   runs or is paused, and goes when it finishes, fails or is cancelled.
//! - `keep`: what becomes of a download whose web view goes before it ends (#115, #84).

pub mod keep;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use emblem_primitives::{DownloadId, Millis, SiteUrl, TabId};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::popups::ExternalUrl;

/// The most rows the list and the store keep: when a download starts past it, the oldest finished
/// rows go first (`Downloads::evict`, with their rows in the store), and on load the oldest go.
pub const DOWNLOAD_CAP: usize = 1_000;
/// The longest file name, in bytes (UTF-8), the copy number included.
pub const MAX_NAME_BYTES: usize = 200;
/// The name of a file whose suggested name has nothing usable left.
pub const FALLBACK_NAME: &str = "download";
/// The highest copy number tried (`name (9999).ext`).
pub const MAX_COPIES: u32 = 9_999;
/// The longest extension kept whole when a name is cut, in bytes (with its dot).
const MAX_KEPT_EXT: usize = 16;

/// What a download is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DownloadState {
    Running,
    /// Paused by the person: the web engine keeps its resume data (memory only).
    Paused,
    Finished,
    /// It stopped on an error; `resumable` when the web engine kept resume data for it.
    Failed {
        resumable: bool,
    },
    Cancelled,
}

impl DownloadState {
    /// The wire name (`window.probe`): `running`, `paused`, `finished`, `failed`, `cancelled`.
    pub fn name(self) -> &'static str {
        match self {
            DownloadState::Running => "running",
            DownloadState::Paused => "paused",
            DownloadState::Finished => "finished",
            DownloadState::Failed { .. } => "failed",
            DownloadState::Cancelled => "cancelled",
        }
    }

    /// Running or paused: not over yet.
    pub fn is_live(self) -> bool {
        matches!(self, DownloadState::Running | DownloadState::Paused)
    }
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// One row of the list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DownloadEntry {
    /// The file name it was saved under.
    pub name: String,
    /// The address it came from, without credentials. `None` once the history is cleared
    /// (`Downloads::forget_origins`), or for an address that is not a `SiteUrl` (`blob:`).
    pub from: Option<SiteUrl>,
    /// Where the file is.
    pub path: String,
    /// When it started.
    pub at: Millis,
    pub state: DownloadState,
    /// Bytes received so far.
    #[serde(default)]
    pub done: u64,
    /// The size, when the server said.
    #[serde(default)]
    pub total: Option<u64>,
    /// From a private tab: listed only while it runs, never written (R4).
    #[serde(default, skip_serializing_if = "is_false")]
    pub private: bool,
    /// The server did not say it can send the rest later (WebKit keeps no resume data for such a
    /// download): Pause is not offered and `download.pause` refuses, so a click on Pause never
    /// turns a running download into a failed one.
    #[serde(default, skip_serializing_if = "is_false")]
    pub no_pause: bool,
    /// Every byte is here, but the web engine holds the file until the person keeps or deletes it
    /// (Windows: SmartScreen does not know the program, #84). The state stays `Running`: an Emblem
    /// that does not know this field still reads the row.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held: Option<Held>,
}

/// A finished file the web engine holds (`DownloadEntry::held`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct Held {
    /// The tab the web engine can show its own question in. `None`: it can't show it.
    pub tab: Option<TabId>,
}

impl DownloadEntry {
    /// The address of a held download for Microsoft Edge (`microsoft-edge:https://..`). `None` for
    /// a private one, which Edge would write to its history (R4), and for an address Edge can't
    /// fetch.
    pub fn edge_address(&self) -> Option<ExternalUrl> {
        let from = self.from.as_ref()?.as_str();
        let web = from.starts_with("https://") || from.starts_with("http://");
        if self.held.is_none() || self.private || !web {
            return None;
        }
        ExternalUrl::parse(&format!("microsoft-edge:{from}")).ok()
    }
}

/// The list of downloads (see the module docs).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Downloads {
    pub entries: BTreeMap<DownloadId, DownloadEntry>,
    /// The ids whose row the store may hold: loaded at start, or started this run from a tab
    /// that may persist. It only grows during a run, so a removal is still written after the
    /// entry is gone.
    pub written: BTreeSet<DownloadId>,
}

impl Downloads {
    /// The list as the store gave it back. A download that was running or paused when Emblem
    /// quit is `Failed {resumable: false}`: its resume data was in memory only.
    pub fn restored(rows: BTreeMap<DownloadId, DownloadEntry>) -> Downloads {
        let written = rows.keys().copied().collect();
        let entries = rows
            .into_iter()
            .map(|(id, mut e)| {
                if e.state.is_live() {
                    e.state = DownloadState::Failed { resumable: false };
                }
                e.private = false;
                e.held = None;
                (id, e)
            })
            .collect();
        Downloads { entries, written }
    }

    /// The rows, newest first (by start time, then by id).
    pub fn newest_first(&self) -> Vec<(DownloadId, &DownloadEntry)> {
        let mut rows: Vec<(DownloadId, &DownloadEntry)> =
            self.entries.iter().map(|(id, e)| (*id, e)).collect();
        rows.sort_by(|a, b| b.1.at.cmp(&a.1.at).then_with(|| b.0.cmp(&a.0)));
        rows
    }

    /// How many are running now. One that waits for the person's answer (`held`) is not.
    pub fn running(&self) -> usize {
        self.entries
            .values()
            .filter(|e| e.state == DownloadState::Running && e.held.is_none())
            .count()
    }

    /// The share done of the running downloads whose size is known, 0 to 1; `None` when no
    /// running download has a known size.
    pub fn progress(&self) -> Option<f64> {
        let (done, total) = self
            .entries
            .values()
            .filter(|e| e.state == DownloadState::Running && e.held.is_none())
            .filter_map(|e| e.total.filter(|t| *t > 0).map(|t| (e.done.min(t), t)))
            .fold((0_u64, 0_u64), |(d, t), (ed, et)| {
                (d.saturating_add(ed), t.saturating_add(et))
            });
        if total == 0 {
            return None;
        }
        // u64 to f64 without `as`: the precision lost past 2^53 bytes does not matter here.
        let f = |n: u64| -> f64 { u32::try_from(n >> 20).map_or(f64::MAX, f64::from) };
        let (d, t) = (f(done), f(total));
        Some(if t > 0.0 {
            (d / t).clamp(0.0, 1.0)
        } else {
            0.0
        })
    }

    /// Clearing the history forgets where each download came from (Task 6).
    pub fn forget_origins(&mut self) {
        self.forget_origins_since(Millis(0));
    }

    /// Clearing the history from `since` on forgets where the downloads that started at or after
    /// it came from: the rows stay, the address goes (a clear of everything is `Millis(0)`).
    pub fn forget_origins_since(&mut self, since: Millis) {
        for e in self.entries.values_mut().filter(|e| e.at >= since) {
            e.from = None;
        }
    }

    /// Drops rows until at most `DOWNLOAD_CAP` are left, called when a download starts: the oldest
    /// (by `at`, then the smaller id) of the finished ones first, then those that failed or were
    /// cancelled; a running or paused row is never dropped (a view holds at most 16, so they are
    /// few). Returns the ids that had a row in the store (`written`), which are gone from the
    /// store with the record of the event that started the download.
    ///
    /// `may_drop_written` is whether that event is written. If it is not (a bench tab's download), no
    /// row that is in the store is dropped (its delete would never reach the file, and the row
    /// would be a ghost that memory has forgotten): only rows that are not in the store go, and the
    /// list stays over the cap by what cannot be dropped, until the next download drops it.
    pub fn evict(&mut self, may_drop_written: bool) -> Vec<DownloadId> {
        let excess = self.entries.len().saturating_sub(DOWNLOAD_CAP);
        if excess == 0 {
            return Vec::new();
        }
        let mut over: Vec<(u8, Millis, DownloadId)> = self
            .entries
            .iter()
            .filter(|(id, _)| may_drop_written || !self.written.contains(*id))
            .filter_map(|(id, e)| match e.state {
                DownloadState::Finished => Some((0, e.at, *id)),
                DownloadState::Failed { .. } | DownloadState::Cancelled => Some((1, e.at, *id)),
                DownloadState::Running | DownloadState::Paused => None,
            })
            .collect();
        over.sort();
        let mut stored = Vec::new();
        for (_, _, id) in over.into_iter().take(excess) {
            self.entries.remove(&id);
            if self.written.remove(&id) {
                stored.push(id);
            }
        }
        stored
    }

    /// The first id the web engine may hand out: one past the largest known.
    pub fn next_id(&self) -> DownloadId {
        let max = self
            .entries
            .keys()
            .chain(self.written.iter())
            .map(|id| id.0)
            .max()
            .unwrap_or(0);
        DownloadId(max.saturating_add(1))
    }
}

/// The ids to drop so at most `DOWNLOAD_CAP` rows stay: the oldest (by `at`, then the smaller
/// id) first.
pub fn prune(rows: &[(DownloadId, Millis)]) -> Vec<DownloadId> {
    if rows.len() <= DOWNLOAD_CAP {
        return Vec::new();
    }
    let mut sorted: Vec<(DownloadId, Millis)> = rows.to_vec();
    sorted.sort_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)));
    let excess = rows.len() - DOWNLOAD_CAP;
    sorted.into_iter().take(excess).map(|(id, _)| id).collect()
}

/// The file name a `Content-Disposition` header asks for, as the server wrote it (not yet
/// sanitised): `filename*=UTF-8''…` (percent-decoded) first, then `filename="…"` or
/// `filename=…`. `None` when it names none. WebKit's own suggestion has already turned `/` into
/// `_`, so the browser reads the header itself and sanitises the name its own way (`sanitize`).
pub fn disposition_filename(header: &str) -> Option<String> {
    let mut plain = None;
    let mut extended = None;
    for part in split_params(header).into_iter().skip(1) {
        let Some((key, value)) = part.split_once('=') else {
            continue;
        };
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        if key == "filename*" {
            let mut pieces = value.splitn(3, '\'');
            let (charset, _lang, text) = (pieces.next(), pieces.next(), pieces.next());
            if charset.is_some_and(|c| c.eq_ignore_ascii_case("utf-8"))
                && let Some(text) = text
            {
                extended = percent_decode(text);
            }
        } else if key == "filename" {
            plain = Some(unquote(value));
        }
    }
    extended.or(plain).filter(|n| !n.is_empty())
}

/// `header` split at the `;` that are not inside a quoted string.
fn split_params(header: &str) -> Vec<String> {
    let mut parts = vec![String::new()];
    let (mut quoted, mut escaped) = (false, false);
    for c in header.chars() {
        if escaped {
            escaped = false;
        } else if quoted && c == '\\' {
            escaped = true;
        } else if c == '"' {
            quoted = !quoted;
        } else if c == ';' && !quoted {
            parts.push(String::new());
            continue;
        }
        if let Some(last) = parts.last_mut() {
            last.push(c);
        }
    }
    parts
}

/// A quoted string's text (backslash escapes undone), or the token as it is.
fn unquote(value: &str) -> String {
    let Some(inner) = value.strip_prefix('"') else {
        return value.to_owned();
    };
    let inner = inner.strip_suffix('"').unwrap_or(inner);
    let mut out = String::new();
    let mut escaped = false;
    for c in inner.chars() {
        if c == '\\' && !escaped {
            escaped = true;
            continue;
        }
        escaped = false;
        out.push(c);
    }
    out
}

/// `%XX` decoded as UTF-8; `None` for a bad escape or bytes that are not UTF-8.
fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(b);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A file name from `suggested` (see the module docs).
pub fn sanitize(suggested: &str) -> String {
    let last = suggested.rsplit(['/', '\\']).next().unwrap_or_default();
    let kept: String = last
        .chars()
        .filter(|c| !c.is_control() && *c != ':' && !is_bidi(*c))
        .collect();
    let name = trim_name(&kept);
    if name.is_empty() {
        return FALLBACK_NAME.to_owned();
    }
    let (stem, ext) = split_ext(name);
    let fitted = fit(stem, ext, "");
    let fitted = trim_name(&fitted);
    if fitted.is_empty() || fitted == "." || fitted == ".." {
        FALLBACK_NAME.to_owned()
    } else {
        fitted.to_owned()
    }
}

/// `name` without leading dots and blanks, or trailing blanks, trimmed until nothing changes
/// (`". .bashrc"` is `bashrc`, `". .."` is empty).
fn trim_name(name: &str) -> &str {
    let mut now = name;
    loop {
        let next = now.trim().trim_start_matches('.');
        if next == now {
            return now;
        }
        now = next;
    }
}

/// Is `path` exactly one plain name inside `dir` (not `.`, not `..`, no deeper)? What may be
/// deleted (a cancelled download's partial file) or shown in the Finder. Pure: the caller also
/// checks the file is a regular file and not a link.
pub fn is_direct_child(dir: &Path, path: &Path) -> bool {
    let Ok(rest) = path.strip_prefix(dir) else {
        return false;
    };
    let mut parts = rest.components();
    matches!(
        (parts.next(), parts.next()),
        (Some(std::path::Component::Normal(_)), None)
    )
}

/// The path in `dir` a download suggested as `suggested` goes to (see the module docs).
pub fn destination(dir: &Path, suggested: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let name = sanitize(suggested);
    let first = dir.join(&name);
    if !exists(&first) {
        return first;
    }
    let (stem, ext) = split_ext(&name);
    let mut last = first;
    for n in 2..=MAX_COPIES.saturating_add(1) {
        last = dir.join(fit(stem, ext, &format!(" ({n})")));
        if !exists(&last) {
            return last;
        }
    }
    // Every copy number is taken: WebKit refuses to write over the last one, and the download
    // fails (it never overwrites).
    last
}

/// The bidi controls that make `exe.pdf` look like `fdp.exe` (U+200E, U+200F, U+202A to
/// U+202E, U+2066 to U+2069).
fn is_bidi(c: char) -> bool {
    matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `name` as stem and extension (with its dot): the last dot that is not the first character.
fn split_ext(name: &str) -> (&str, &str) {
    match name.rfind('.') {
        Some(at) if at > 0 => name.split_at(at),
        _ => (name, ""),
    }
}

/// `stem + copy + ext`, at most `MAX_NAME_BYTES`: the stem is cut on a character boundary; an
/// extension longer than `MAX_KEPT_EXT` is cut as part of the whole.
fn fit(stem: &str, ext: &str, copy: &str) -> String {
    if ext.len() > MAX_KEPT_EXT {
        let whole = format!("{stem}{ext}");
        let room = MAX_NAME_BYTES.saturating_sub(copy.len());
        return format!("{}{copy}", cut(&whole, room));
    }
    let room = MAX_NAME_BYTES.saturating_sub(copy.len() + ext.len());
    format!("{}{copy}{ext}", cut(stem, room).trim_end())
}

/// The longest prefix of `s` of at most `max` bytes that ends on a character boundary.
fn cut(s: &str, max: usize) -> &str {
    let mut end = s.len().min(max);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s.get(..end).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn none(_: &Path) -> bool {
        false
    }

    #[test]
    fn only_a_held_public_web_download_goes_to_edge() {
        let mut d = entry(1, DownloadState::Running);
        d.from = SiteUrl::parse("https://a.example/a.exe").ok();
        assert_eq!(d.edge_address(), None, "not held");
        d.held = Some(Held { tab: None });
        assert_eq!(
            d.edge_address().map(|u| u.as_str().to_owned()),
            Some("microsoft-edge:https://a.example/a.exe".to_owned())
        );
        d.private = true;
        assert_eq!(d.edge_address(), None, "R4");
        d.private = false;
        d.from = None;
        assert_eq!(d.edge_address(), None);
    }

    #[test]
    fn destination_table() {
        let dir = Path::new("/Users/a/Downloads");
        let long = "a".repeat(300);
        let cases: Vec<(&str, String)> = vec![
            ("report.pdf", "report.pdf".to_owned()),
            ("../../etc/passwd", "passwd".to_owned()),
            ("..\\..\\win.ini", "win.ini".to_owned()),
            ("/etc/passwd", "passwd".to_owned()),
            (".bashrc", "bashrc".to_owned()),
            ("...hidden.txt", "hidden.txt".to_owned()),
            ("..", FALLBACK_NAME.to_owned()),
            ("", FALLBACK_NAME.to_owned()),
            ("   ", FALLBACK_NAME.to_owned()),
            ("a:b", "ab".to_owned()),
            ("bad\u{0}na\u{7}me\n.txt", "badname.txt".to_owned()),
            ("evil\u{202e}fdp.exe", "evilfdp.exe".to_owned()),
            ("ภาษาไทย 🎉.zip", "ภาษาไทย 🎉.zip".to_owned()),
            ("dir/", FALLBACK_NAME.to_owned()),
            // Blanks between dots: the trim goes on until nothing changes.
            (". .bashrc", "bashrc".to_owned()),
            (" . . .ssh", "ssh".to_owned()),
            (". .", FALLBACK_NAME.to_owned()),
            (". ..", FALLBACK_NAME.to_owned()),
            ("x/. ..", FALLBACK_NAME.to_owned()),
            (".", FALLBACK_NAME.to_owned()),
        ];
        for (suggested, want) in cases {
            let got = destination(dir, suggested, none);
            assert_eq!(got, dir.join(&want), "{suggested:?}");
            // Containment by components: exactly one plain name below the folder.
            assert!(
                is_direct_child(dir, &got),
                "{suggested:?}: {}",
                got.display()
            );
            let name = got.file_name().and_then(|n| n.to_str()).unwrap();
            assert!(
                !name.starts_with('.') && !name.starts_with(' '),
                "{suggested:?}"
            );
        }
        // 300 characters: cut to 200 bytes.
        let got = destination(dir, &long, none);
        let name = got.file_name().and_then(|n| n.to_str()).unwrap();
        assert_eq!(name, "a".repeat(MAX_NAME_BYTES));
        // A long name keeps its extension.
        let got = destination(dir, &format!("{long}.pdf"), none);
        let name = got.file_name().and_then(|n| n.to_str()).unwrap();
        assert_eq!(name.len(), MAX_NAME_BYTES);
        assert!(name.ends_with(".pdf"), "{name}");
        // A long Thai and emoji name is cut on a character boundary.
        let wide = "ไทย🎉".repeat(40);
        let got = destination(dir, &wide, none);
        let name = got.file_name().and_then(|n| n.to_str()).unwrap();
        assert!(
            name.len() <= MAX_NAME_BYTES && !name.is_empty(),
            "{}",
            name.len()
        );
        assert!(wide.starts_with(name));
    }

    #[test]
    fn direct_children_only() {
        let dir = Path::new("/Users/a/Downloads");
        assert!(is_direct_child(dir, &dir.join("x.bin")));
        for bad in [
            dir.to_path_buf(),
            dir.join(".."),
            dir.join("."),
            dir.join("a/b"),
            dir.join("../x.bin"),
            PathBuf::from("/Users/a/x.bin"),
            PathBuf::from("/Users/a/Downloads2/x.bin"),
            PathBuf::from("x.bin"),
        ] {
            assert!(!is_direct_child(dir, &bad), "{}", bad.display());
        }
    }

    #[test]
    fn download_name_is_sanitised_and_unique() {
        // Review Focus 2: a name that exists, and a name with `../` a page chose.
        let dir = Path::new("/Users/a/Downloads");
        let taken = [dir.join("x.bin"), dir.join("x (2).bin"), dir.join("notes")];
        let exists = |p: &Path| taken.iter().any(|t| t == p);
        assert_eq!(
            destination(dir, "../../x.bin", exists),
            dir.join("x (3).bin")
        );
        assert_eq!(destination(dir, "notes", exists), dir.join("notes (2)"));
        assert_eq!(destination(dir, "fresh.bin", exists), dir.join("fresh.bin"));
        // Never a path outside the folder, never one that exists, whatever is suggested.
        for s in ["../x.bin", "/x.bin", "a/../../x.bin", "x.bin", "..\\x.bin"] {
            let p = destination(dir, s, exists);
            assert_eq!(p.parent(), Some(dir), "{s}");
            assert!(!exists(&p), "{s}: {}", p.display());
        }
        // A copy number never takes the name past the cap.
        let long = format!("{}.bin", "b".repeat(300));
        let first = destination(dir, &long, none);
        let all = |p: &Path| p == first;
        let second = destination(dir, &long, all);
        let name = second.file_name().and_then(|n| n.to_str()).unwrap();
        assert!(name.len() <= MAX_NAME_BYTES, "{}", name.len());
        assert!(name.ends_with(" (2).bin"), "{name}");
    }

    #[test]
    fn disposition_filenames() {
        let cases = [
            (r#"attachment; filename="../../x.bin""#, Some("../../x.bin")),
            ("attachment; filename=report.pdf", Some("report.pdf")),
            (r#"attachment; filename="a;b.txt""#, Some("a;b.txt")),
            (r#"attachment; filename="q\"uote.txt""#, Some("q\"uote.txt")),
            (
                r#"attachment; filename="fallback.txt"; filename*=UTF-8''%E0%B9%84%E0%B8%97%E0%B8%A2%20%F0%9F%8E%89.zip"#,
                Some("ไทย 🎉.zip"),
            ),
            (
                "attachment; filename*=utf-8''%2E%2E%2Fevil",
                Some("../evil"),
            ),
            (
                "attachment; filename*=UTF-8''%ZZ; filename=ok.bin",
                Some("ok.bin"),
            ),
            ("attachment", None),
            ("inline; filename=\"\"", None),
        ];
        for (header, want) in cases {
            assert_eq!(disposition_filename(header).as_deref(), want, "{header}");
        }
        // And what it gives goes through `sanitize` like any other name.
        let dir = Path::new("/d");
        let name = disposition_filename(r#"attachment; filename="../../x.bin""#).unwrap();
        assert_eq!(destination(dir, &name, none), dir.join("x.bin"));
    }

    fn entry(at: u64, state: DownloadState) -> DownloadEntry {
        DownloadEntry {
            name: "f.bin".to_owned(),
            from: SiteUrl::parse("https://a.test/f.bin").ok(),
            path: "/d/f.bin".to_owned(),
            at: Millis(at),
            state,
            done: 0,
            total: None,
            private: false,
            no_pause: false,
            held: None,
        }
    }

    #[test]
    fn restored_rows_that_were_live_failed_and_ids_continue() {
        let mut rows = BTreeMap::new();
        rows.insert(DownloadId(3), entry(1, DownloadState::Running));
        rows.insert(DownloadId(7), entry(2, DownloadState::Paused));
        rows.insert(DownloadId(5), entry(3, DownloadState::Finished));
        let d = Downloads::restored(rows);
        let failed = DownloadState::Failed { resumable: false };
        assert_eq!(d.entries[&DownloadId(3)].state, failed);
        assert_eq!(d.entries[&DownloadId(7)].state, failed);
        assert_eq!(d.entries[&DownloadId(5)].state, DownloadState::Finished);
        assert_eq!(d.next_id(), DownloadId(8));
        assert_eq!(d.written.len(), 3);
        let order: Vec<u64> = d.newest_first().iter().map(|(id, _)| id.0).collect();
        assert_eq!(order, [5, 7, 3]);
    }

    #[test]
    fn prune_drops_the_oldest_past_the_cap() {
        let rows: Vec<(DownloadId, Millis)> = (1..=1_005)
            .map(|n| (DownloadId(n), Millis(10_000 - n)))
            .collect();
        let gone = prune(&rows);
        assert_eq!(gone.len(), 5);
        // The largest ids started first here, so they are the oldest.
        assert!(gone.iter().all(|id| id.0 > 1_000), "{gone:?}");
        assert!(prune(&rows[..DOWNLOAD_CAP]).is_empty());
    }

    #[test]
    fn forget_origins_clears_every_from() {
        let mut d = Downloads::default();
        d.entries
            .insert(DownloadId(1), entry(1, DownloadState::Finished));
        d.forget_origins();
        assert!(d.entries.values().all(|e| e.from.is_none()));
    }

    #[test]
    fn progress_counts_running_downloads_with_a_size() {
        let mut d = Downloads::default();
        let mut a = entry(1, DownloadState::Running);
        a.done = 1 << 20;
        a.total = Some(4 << 20);
        d.entries.insert(DownloadId(1), a);
        d.entries
            .insert(DownloadId(2), entry(1, DownloadState::Running));
        assert_eq!(d.running(), 2);
        assert_eq!(d.progress(), Some(0.25));
        d.entries.clear();
        assert_eq!(d.progress(), None);
    }
}
