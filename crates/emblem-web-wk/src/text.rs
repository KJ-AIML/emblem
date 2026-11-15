//! Reading a string a page can influence without ever aborting.
//!
//! `NSString::to_string()` (objc2 0.6.5) goes through `UTF8String`, which answers NULL for a string
//! that holds half a surrogate pair (`"\u{d83d}"`, which a page's own script, text or title can make:
//! JavaScript strings are UTF-16 and may hold one). objc2 then builds a slice from that NULL, and in a
//! debug build its precondition check ends the process with "non-unwinding panic. aborting."
//! (`wk::guard` cannot catch it); a release build answers `""`. R5 says never crash, so every string a
//! page can put a lone surrogate in is read here instead: the **UTF-16 units** are copied out with
//! `characterAtIndex:` (a safe call, in bounds by construction) and decoded with
//! `String::from_utf16_lossy`, which puts U+FFFD where a half was. The length is checked first, on the
//! object, so a string over the caller's cap is never copied at all.
//!
//! Every string a page (or a server) can put text in is read here: the Curtain's and the PiP
//! script's answers, page titles, dialog texts (alert, confirm, prompt and its default), a sign-in's
//! realm, the `Content-Disposition` header, a download's suggested name, a script's result, its
//! description and an exception's message. `to_string()` stays only on strings that cannot hold
//! half a pair: the URLs of a navigation request (`absoluteString`; the address a page *commits* is read
//! by `read_url`, and the address a navigation asks for by `url_text`: both refuse one over 2 MiB), hosts and schemes of a protection space or an origin, the
//! key path of an observation, and the framework's own error descriptions (`rules.rs`).
//!
//! **Sizes (R1, R5).** None of them is read whole whatever its length: a page sets its title, its
//! dialogs' texts and its script results, a server its headers, and a copy is two bytes a unit
//! here and then the UTF-8 again. Each has a cap, and nothing past it is copied:
//!
//! | String | Cap | Past it |
//! | --- | --- | --- |
//! | a script's answer (`page.text`, reading mode, find, icon links, the picker's start) | the effect's or the caller's `max_units` | not copied: an error (the scripts cut their own answers below it) |
//! | page title | `MAX_TITLE_CHARS` (1,000) characters | cut, with "…" (`text_clip`) |
//! | alert, confirm and prompt message, sign-in realm | `dialogs::MAX_TEXT` (1,000) characters | cut, with "…": what the dialog showed already (`DialogKind::clipped`) |
//! | prompt default | `dialogs::MAX_ANSWER` (16,384) units | dropped (no default): a typed answer that long is refused too |
//! | exception message, error description | `MAX_MESSAGE_CHARS` (1,000) characters | cut, with "…" |
//! | `Content-Disposition` | `MAX_DISPOSITION_UNITS` (8,192) units | is it an attachment: read from its first 8,192 units; its file name: none (the suggested name is used) |
//! | a download's suggested name | `MAX_SUGGESTED_UNITS` (4,096) units | none (the fallback name, `downloads::sanitize`) |
//! | the address a navigation or a `window.open` asks for, or a page commits | `MAX_COMMITTED_URL_UNITS` (2 MiB) units | refused in the policy decision, before any copy (`url_text`): a navigation is cancelled and the view stays on its page, a window is blocked with no address; one that commits anyway is reported as its site and its load stopped (`delegates::backstop_origin`); each refusal is counted and logged (`refuse_url`) |
//!
//! Every cap is far above what a page shows for that string (a tab shows a few dozen characters of
//! a title, history keeps 300; a file name is at most 255 bytes on APFS; servers refuse header lines
//! over 8 KiB), so ordinary pages read as before.

use std::ptr::NonNull;

use objc2_foundation::{NSRange, NSString};

/// The text of `s` if it is at most `max_units` UTF-16 units long, a half surrogate pair becoming
/// U+FFFD; `None` for a longer one (nothing of it is copied).
pub(crate) fn text_of(s: &NSString, max_units: usize) -> Option<String> {
    let len = s.length();
    if len > max_units {
        return None;
    }
    let mut units: Vec<u16> = vec![0; len];
    if len > 0 {
        // SAFETY: `units` holds `len` initialised `u16`s and `0..len` is the whole of `s` (its
        // `length`), so `getCharacters:range:` writes exactly `len` units, all in bounds.
        unsafe {
            s.getCharacters_range(
                NonNull::from(units.as_mut_slice()).cast::<u16>(),
                NSRange::new(0, len),
            );
        }
    }
    Some(String::from_utf16_lossy(&units))
}

/// The longest address a page may ask for or commit, in UTF-16 units: 2 MiB of them, Chrome's
/// limit. An address (`absoluteString`) is all ASCII, so a unit is a byte: 2 MiB of address. A
/// navigation, a `window.open` and a commit over it are refused before any of the address is read
/// (`within_url_limit_of`); one that commits anyway is reported as its site (`delegates::backstop_origin`).
/// The tab, the session and the history copy an address, so the limit is the door.
pub(crate) const MAX_COMMITTED_URL_UNITS: usize = emblem_primitives::MAX_URL_BYTES;

/// What `read_url` made of a committed address.
#[derive(Debug)]
pub(crate) enum UrlRead {
    /// An address a tab can have.
    Url(emblem_primitives::SiteUrl),
    /// Over `MAX_COMMITTED_URL_UNITS` UTF-16 units (this many): none of it was copied.
    TooLong(usize),
    /// Not a URL, or one whose scheme a tab cannot have.
    Unusable,
}

/// `read()`'s answer if an address of `units` UTF-16 units is within `limit`, else `Err(units)` and `read`
/// is not called: the length is the `NSString`'s own (`length`, no copy), so a 20 MB address is refused
/// without a byte of it being touched. `limit` is `MAX_COMMITTED_URL_UNITS`, or what a debug build's tests
/// moved it to (`set_url_limits`).
pub(crate) fn within_url_limit_of<T>(
    units: usize,
    limit: usize,
    read: impl FnOnce() -> T,
) -> Result<T, usize> {
    if units > limit {
        Err(units)
    } else {
        Ok(read())
    }
}

/// The text of the address `s`, or `Err(units)` when it is over the limit (nothing of it copied).
pub(crate) fn url_text(s: &NSString) -> Result<String, usize> {
    url_text_within(s, MAX_COMMITTED_URL_UNITS)
}

/// `url_text` for the address of a navigation a page or the engine asks for (the policy decision): the
/// same limit, except that a debug build's tests can move it (`set_url_limits_for_test`) to let an
/// over-limit address through to the commit and drive the backstop there.
pub(crate) fn url_text_for_policy(s: &NSString) -> Result<String, usize> {
    url_text_within(s, policy_limit())
}

fn url_text_within(s: &NSString, limit: usize) -> Result<String, usize> {
    let units = s.length();
    // Within the limit the length is known, so exactly that many units are copied.
    within_url_limit_of(units, limit, || text_of(s, units).unwrap_or_default())
}

/// The limits the policy decision and the commit apply: `MAX_COMMITTED_URL_UNITS` for both; in a debug
/// build a test can move them apart (`set_url_limits`): the policy's up, so an over-limit address reaches
/// the commit, and the commit's down, so the backstop can be driven with an address a loopback server
/// delivers reliably (WebKit's network layer sometimes stalls on a request line of 2 MiB).
#[cfg(debug_assertions)]
static POLICY_LIMIT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(MAX_COMMITTED_URL_UNITS);
#[cfg(debug_assertions)]
static COMMIT_LIMIT: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(MAX_COMMITTED_URL_UNITS);

#[cfg(debug_assertions)]
fn policy_limit() -> usize {
    POLICY_LIMIT.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(debug_assertions))]
fn policy_limit() -> usize {
    MAX_COMMITTED_URL_UNITS
}

#[cfg(debug_assertions)]
fn commit_limit() -> usize {
    COMMIT_LIMIT.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(debug_assertions))]
fn commit_limit() -> usize {
    MAX_COMMITTED_URL_UNITS
}

/// Sets (`Some((policy, commit))`) or restores (`None`) the two limits. A debug build only: a release
/// build has no such switch.
#[cfg(debug_assertions)]
pub(crate) fn set_url_limits(limits: Option<(usize, usize)>) {
    let (policy, commit) = limits.unwrap_or((MAX_COMMITTED_URL_UNITS, MAX_COMMITTED_URL_UNITS));
    POLICY_LIMIT.store(policy, std::sync::atomic::Ordering::Relaxed);
    COMMIT_LIMIT.store(commit, std::sync::atomic::Ordering::Relaxed);
}

/// The address `s` names, if it is a `SiteUrl` of at most `MAX_COMMITTED_URL_UNITS` units; a longer
/// one is `TooLong` and nothing of it is copied.
pub(crate) fn read_url(s: &NSString) -> UrlRead {
    match url_text_within(s, commit_limit()) {
        Err(units) => UrlRead::TooLong(units),
        Ok(text) => match emblem_primitives::SiteUrl::parse(&text) {
            Ok(url) => UrlRead::Url(url),
            Err(_) => UrlRead::Unusable,
        },
    }
}

/// How many addresses over the limit were refused (a navigation, a `window.open`, a commit, a
/// redirect). For tests and diagnostics (`WkEngine::urls_refused`).
static URLS_REFUSED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// An address of `units` units over the limit was refused (`what` says where): counted, and logged
/// the first time and then every hundredth, so a page that asks in a loop cannot fill the log.
pub(crate) fn refuse_url(what: &str, units: usize) {
    let n = URLS_REFUSED
        .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
        .saturating_add(1);
    if n == 1 || n.is_multiple_of(100) {
        crate::wk::report(&format!(
            "{what}: an address of {units} UTF-16 units is over the {MAX_COMMITTED_URL_UNITS} allowed ({n} refused so far)"
        ));
    }
}

/// How many addresses over the limit were refused so far.
pub(crate) fn urls_refused() -> u64 {
    URLS_REFUSED.load(std::sync::atomic::Ordering::Relaxed)
}

/// The longest page title kept, in characters (more than any window shows).
pub(crate) const MAX_TITLE_CHARS: usize = 1_000;

/// The longest exception message or error description kept, in characters.
pub(crate) const MAX_MESSAGE_CHARS: usize = 1_000;

/// The most of a `Content-Disposition` header read, in UTF-16 units.
pub(crate) const MAX_DISPOSITION_UNITS: usize = 8 * 1024;

/// The longest suggested file name of a download read, in UTF-16 units.
pub(crate) const MAX_SUGGESTED_UNITS: usize = 4 * 1024;

/// The first `max_units` UTF-16 units of `s` (all of it when shorter), a half surrogate pair of the
/// page's becoming U+FFFD. Only those units are copied. A pair that the cut would split is left out
/// whole, so the cut itself never makes a U+FFFD.
pub(crate) fn text_prefix(s: &NSString, max_units: usize) -> String {
    let len = s.length();
    let take = len.min(max_units);
    let mut units: Vec<u16> = vec![0; take];
    if take > 0 {
        // SAFETY: `units` holds `take` initialised `u16`s and `0..take` is within `s` (`take` is at
        // most its `length`), so `getCharacters:range:` writes exactly `take` units, all in bounds.
        unsafe {
            s.getCharacters_range(
                NonNull::from(units.as_mut_slice()).cast::<u16>(),
                NSRange::new(0, take),
            );
        }
    }
    if take < len && units.last().is_some_and(|u| (0xd800..=0xdbff).contains(u)) {
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

/// `s` cut to its first `max_chars` characters, with "…" after them when it had more; at most
/// `2 x (max_chars + 1)` UTF-16 units are copied (a character is one or two), a half surrogate pair
/// becoming U+FFFD.
pub(crate) fn text_clip(s: &NSString, max_chars: usize) -> String {
    let units = max_chars.saturating_add(1).saturating_mul(2);
    let text = text_prefix(s, units);
    match text.char_indices().nth(max_chars) {
        Some((at, _)) => format!("{}…", &text[..at]),
        None => text,
    }
}

/// An `NSString` of exactly these UTF-16 units (which may be invalid): for tests.
#[cfg(test)]
pub(crate) fn ns(units: &[u16]) -> objc2::rc::Retained<NSString> {
    // SAFETY: the pointer is to `units.len()` initialised `u16`s, alive for the call, which copies
    // them.
    unsafe {
        NSString::stringWithCharacters_length(NonNull::from(units).cast::<u16>(), units.len())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_is_read_whole_and_a_half_surrogate_becomes_a_replacement() {
        assert_eq!(text_of(&ns(&[]), 10).as_deref(), Some(""));
        assert_eq!(text_of(&ns(&[0x61, 0x62]), 10).as_deref(), Some("ab"));
        // A whole pair is one character (U+1F600).
        assert_eq!(
            text_of(&ns(&[0x61, 0xd83d, 0xde00]), 10).as_deref(),
            Some("a\u{1f600}")
        );
        // Half a pair, at the end, at the start, in the middle, and two highs in a row: what
        // `to_string()` would abort on (a debug build) or empty (a release build).
        assert_eq!(
            text_of(&ns(&[0x61, 0xd83d]), 10).as_deref(),
            Some("a\u{fffd}")
        );
        assert_eq!(
            text_of(&ns(&[0xde00, 0x61]), 10).as_deref(),
            Some("\u{fffd}a")
        );
        assert_eq!(
            text_of(&ns(&[0x61, 0xdc00, 0x62]), 10).as_deref(),
            Some("a\u{fffd}b")
        );
        assert_eq!(
            text_of(&ns(&[0xd83d, 0xd83d]), 10).as_deref(),
            Some("\u{fffd}\u{fffd}")
        );
    }

    /// Task 17 (B1): a prefix copies at most its units, never splits a pair, and keeps the page's
    /// own halves as U+FFFD; a clip cuts at a character count and says so with "…".
    #[test]
    fn a_prefix_and_a_clip_copy_no_more_than_their_cap() {
        let long = ns(&vec![0x61; 1_000_000]);
        assert_eq!(text_prefix(&long, 10), "a".repeat(10));
        assert_eq!(text_prefix(&long, 0), "");
        assert_eq!(text_prefix(&ns(&[0x61, 0x62]), 10), "ab");
        // A pair across the cut is left out whole; one before it stays.
        let pair = ns(&[0x61, 0xd83d, 0xde00, 0x62]);
        assert_eq!(text_prefix(&pair, 2), "a");
        assert_eq!(text_prefix(&pair, 3), "a\u{1f600}");
        // The page's own half (not one the cut made) is a U+FFFD, at the end too.
        assert_eq!(text_prefix(&ns(&[0x61, 0xd83d]), 10), "a\u{fffd}");
        assert_eq!(text_prefix(&ns(&[0x61, 0xdc00, 0x62]), 2), "a\u{fffd}");

        let clipped = text_clip(&long, 1_000);
        assert_eq!(clipped.chars().count(), 1_001);
        assert!(clipped.ends_with("a…"));
        assert_eq!(text_clip(&ns(&[0x61; 1_000]), 1_000), "a".repeat(1_000));
        // Two-unit characters: still 1,000 of them, and a cut pair is never half there.
        let emoji: Vec<u16> = [0xd83d, 0xde00].repeat(5_000);
        let clipped = text_clip(&ns(&emoji), 1_000);
        assert_eq!(clipped.chars().count(), 1_001);
        assert!(!clipped.contains('\u{fffd}'));
        assert_eq!(
            text_clip(&ns(&emoji[..2_000]), 1_000),
            "\u{1f600}".repeat(1_000)
        );
    }

    /// F-3: a page's committed address is refused over 2 MiB of UTF-16 units, before any of it is
    /// copied; at the limit it is a `SiteUrl` like any other.
    #[test]
    fn a_committed_address_over_two_mib_is_refused_and_not_copied() {
        let head = "https://a.example/?";
        let at_limit = |extra: usize| {
            let units: Vec<u16> = head
                .encode_utf16()
                .chain(std::iter::repeat_n(
                    0x61,
                    MAX_COMMITTED_URL_UNITS - head.len() + extra,
                ))
                .collect();
            ns(&units)
        };
        assert_eq!(MAX_COMMITTED_URL_UNITS, 2 * 1024 * 1024);
        match read_url(&at_limit(0)) {
            UrlRead::Url(url) => assert_eq!(url.as_str().len(), MAX_COMMITTED_URL_UNITS),
            other => panic!("not read: {other:?}"),
        }
        assert!(matches!(
            read_url(&at_limit(1)),
            UrlRead::TooLong(units) if units == MAX_COMMITTED_URL_UNITS + 1
        ));
        // 20 MB: refused by its length, on the object, without a copy (the units are what the
        // string's `length` says, which is all that is looked at).
        let huge = ns(&vec![0x61; 20 << 20]);
        assert!(matches!(read_url(&huge), UrlRead::TooLong(units) if units == 20 << 20));
        // Not a URL, and a scheme a tab cannot have: neither is refused for its length.
        assert!(matches!(read_url(&ns(&[0x61, 0x62])), UrlRead::Unusable));
        let js: Vec<u16> = "javascript:alert(1)".encode_utf16().collect();
        assert!(matches!(read_url(&ns(&js)), UrlRead::Unusable));
    }

    /// Whole-branch review WA-2: an address a page asks for is checked by its length before any
    /// of it is read, for a navigation as for a commit.
    #[test]
    fn an_address_over_the_limit_is_refused_before_anything_is_read() {
        // The gate on its own: past the limit, the closure that would copy is never called.
        let copied = std::cell::Cell::new(false);
        let read = || {
            copied.set(true);
            "copied".to_owned()
        };
        assert_eq!(
            within_url_limit_of(3 << 20, MAX_COMMITTED_URL_UNITS, read),
            Err(3 << 20)
        );
        assert!(
            !copied.get(),
            "the address was read although it is too long"
        );
        assert_eq!(
            within_url_limit_of(MAX_COMMITTED_URL_UNITS + 1, MAX_COMMITTED_URL_UNITS, read),
            Err(MAX_COMMITTED_URL_UNITS + 1)
        );
        assert!(!copied.get());
        assert_eq!(
            within_url_limit_of(MAX_COMMITTED_URL_UNITS, MAX_COMMITTED_URL_UNITS, read).as_deref(),
            Ok("copied")
        );
        assert!(copied.get());
        // On an `NSString` of 3 MiB: refused by its length, whatever it holds.
        assert_eq!(url_text(&ns(&vec![0x61; 3 << 20])), Err(3 << 20));
        assert_eq!(url_text(&ns(&[0x61, 0x62])).as_deref(), Ok("ab"));
        // 2 MiB of units is 2 MiB of ASCII: an address (`absoluteString`) is all ASCII.
        assert_eq!(MAX_COMMITTED_URL_UNITS, 2 * 1024 * 1024);
    }

    #[test]
    fn a_string_over_the_cap_is_not_copied() {
        let long: Vec<u16> = vec![0x61; 1_000_000];
        let s = ns(&long);
        assert_eq!(text_of(&s, 999_999), None);
        assert_eq!(text_of(&s, 1_000_000).map(|t| t.len()), Some(1_000_000));
        // Exactly at the cap is read, one over is not.
        let s = ns(&[0x61, 0x62, 0x63]);
        assert_eq!(text_of(&s, 3).as_deref(), Some("abc"));
        assert_eq!(text_of(&s, 2), None);
        assert_eq!(text_of(&s, 0), None);
    }
}
