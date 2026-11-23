//! The clipboard for a copied password (P4 decision 17): prepared `currentHostOnly` (no Universal
//! Clipboard), with the string plus `org.nspasteboard.ConcealedType` and
//! `org.nspasteboard.TransientType` (empty data: clipboard managers read these as "do not keep, do
//! not show"); cleared later only if its change count is unchanged (another copy since is left
//! alone).
//!
//! A test world and every test use a named pasteboard (`Board::Named("app.emblem.test.<name>")`),
//! never the person's (`Board::General`). Call these on the main thread (the app does).

#![allow(unsafe_code)]

use emblem_primitives::Secret;
use objc2::rc::Retained;
use objc2_app_kit::{NSPasteboard, NSPasteboardContentsOptions, NSPasteboardTypeString};
use objc2_foundation::{NSData, NSString};

/// The marker type for a secret (nspasteboard.org): clipboard managers do not show or keep it.
pub const CONCEALED_TYPE: &str = "org.nspasteboard.ConcealedType";
/// The marker type for something that is not to be kept in a clipboard history.
pub const TRANSIENT_TYPE: &str = "org.nspasteboard.TransientType";
/// The plain-text type (`NSPasteboardTypeString`).
pub const TEXT_TYPE: &str = "public.utf8-plain-text";

/// Which pasteboard.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Board {
    /// The person's clipboard (the real world only).
    General,
    /// A named pasteboard, `app.emblem.test.<name>` (tests and test worlds).
    Named(String),
}

/// Why a write failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum PasteboardError {
    #[error("no pasteboard here")]
    Unavailable,
}

fn pasteboard(board: &Board) -> Retained<NSPasteboard> {
    match board {
        Board::General => NSPasteboard::generalPasteboard(),
        Board::Named(name) => NSPasteboard::pasteboardWithName(&NSString::from_str(name)),
    }
}

fn text_type() -> &'static NSString {
    // SAFETY: a constant AppKit exports; it lives as long as the process.
    unsafe { NSPasteboardTypeString }
}

fn count_of(n: isize) -> i64 {
    i64::try_from(n).unwrap_or(i64::MAX)
}

/// Puts `s` on `board`, concealed and transient, this Mac only; answers the new change count.
pub fn put_concealed(board: &Board, s: &Secret) -> Result<i64, PasteboardError> {
    let pb = pasteboard(board);
    pb.prepareForNewContentsWithOptions(NSPasteboardContentsOptions::CurrentHostOnly);
    let text = NSString::from_str(s.expose());
    let empty = NSData::new();
    let wrote = pb.setString_forType(&text, text_type())
        && pb.setData_forType(Some(&empty), &NSString::from_str(CONCEALED_TYPE))
        && pb.setData_forType(Some(&empty), &NSString::from_str(TRANSIENT_TYPE));
    if !wrote {
        pb.clearContents();
        return Err(PasteboardError::Unavailable);
    }
    Ok(count_of(pb.changeCount()))
}

/// The board's change count now.
pub fn change_count(board: &Board) -> i64 {
    count_of(pasteboard(board).changeCount())
}

/// Clears `board` if its change count is still `count`; answers whether it did.
pub fn clear_if_unchanged(board: &Board, count: i64) -> bool {
    let pb = pasteboard(board);
    if count_of(pb.changeCount()) != count {
        return false;
    }
    pb.clearContents();
    true
}

/// Puts plain `text` on `board` (a username: a normal copy); answers the new change count.
pub fn put_text(board: &Board, text: &str) -> Result<i64, PasteboardError> {
    let pb = pasteboard(board);
    pb.clearContents();
    if !pb.setString_forType(&NSString::from_str(text), text_type()) {
        return Err(PasteboardError::Unavailable);
    }
    Ok(count_of(pb.changeCount()))
}

/// The types `board` holds now (the live suite checks the markers; never logged).
#[doc(hidden)]
pub fn types(board: &Board) -> Vec<String> {
    pasteboard(board)
        .types()
        .map(|types| types.iter().map(|t| t.to_string()).collect())
        .unwrap_or_default()
}

/// Whether `board` holds the text `expected` (the live suite; the text itself is never returned).
#[doc(hidden)]
pub fn holds_text(board: &Board, expected: &str) -> bool {
    pasteboard(board)
        .stringForType(text_type())
        .is_some_and(|s| s.to_string() == expected)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_marker_types_are_nspasteboard_orgs() {
        assert_eq!(CONCEALED_TYPE, "org.nspasteboard.ConcealedType");
        assert_eq!(TRANSIENT_TYPE, "org.nspasteboard.TransientType");
        assert_eq!(text_type().to_string(), TEXT_TYPE);
    }
}
