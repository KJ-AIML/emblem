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
//! Used by the Curtain's message handler (`curtain::read_answer`). Other reads of page-influenced
//! strings in this crate still use `to_string()` (page titles, dialog texts, script results,
//! download names): they predate this module and are listed in the Task 13 fix-round report for the
//! hardening pass.

use objc2_foundation::NSString;

/// The text of `s` if it is at most `max_units` UTF-16 units long, a half surrogate pair becoming
/// U+FFFD; `None` for a longer one (nothing of it is copied).
pub(crate) fn text_of(s: &NSString, max_units: usize) -> Option<String> {
    let len = s.length();
    if len > max_units {
        return None;
    }
    let mut units: Vec<u16> = Vec::with_capacity(len);
    for at in 0..len {
        units.push(s.characterAtIndex(at));
    }
    Some(String::from_utf16_lossy(&units))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An `NSString` of exactly these UTF-16 units (which may be invalid).
    fn ns(units: &[u16]) -> objc2::rc::Retained<NSString> {
        // SAFETY: the pointer is to `units.len()` initialised `u16`s, alive for the call, which copies
        // them.
        unsafe {
            NSString::stringWithCharacters_length(
                std::ptr::NonNull::from(units).cast::<u16>(),
                units.len(),
            )
        }
    }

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
