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
//! half a pair: URLs (`absoluteString`), hosts and schemes of a protection space or an origin, the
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
