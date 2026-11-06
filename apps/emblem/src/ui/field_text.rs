//! The address field's text and caret, as plain data: no GPUI, so it is unit-tested.
//!
//! Offsets are bytes of the UTF-8 text and always fall on `char` boundaries. The platform's input
//! handler speaks UTF-16 code units; the `*_utf16` methods convert. The caret moves and deletes one
//! `char` (a code point) at a time: a Thai vowel mark or an emoji modifier is its own step
//! (grapheme clusters are deferred).

use std::ops::Range;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldText {
    text: String,
    /// The selection; empty is the caret.
    selected: Range<usize>,
    /// The caret is at the start of the selection.
    reversed: bool,
    /// The text an input method is composing.
    marked: Option<Range<usize>>,
}

impl FieldText {
    /// `text`, all of it selected.
    pub fn with_all_selected(text: String) -> FieldText {
        FieldText {
            selected: 0..text.len(),
            text,
            reversed: false,
            marked: None,
        }
    }

    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn selected(&self) -> Range<usize> {
        self.selected.clone()
    }

    pub fn marked(&self) -> Option<Range<usize>> {
        self.marked.clone()
    }

    pub fn caret(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    /// The selected text, when the selection is not empty.
    pub fn selected_text(&self) -> Option<&str> {
        self.text.get(self.selected()).filter(|s| !s.is_empty())
    }

    /// The `char` boundary before `at` (0 at the start).
    pub fn before(&self, at: usize) -> usize {
        self.text
            .get(..at)
            .and_then(|s| s.char_indices().next_back())
            .map_or(0, |(i, _)| i)
    }

    /// The `char` boundary after `at` (the end at the end).
    pub fn after(&self, at: usize) -> usize {
        self.text
            .get(at..)
            .and_then(|s| s.chars().next())
            .map_or(self.text.len(), |c| at + c.len_utf8())
    }

    fn move_to(&mut self, at: usize) {
        let at = at.min(self.text.len());
        self.selected = at..at;
        self.reversed = false;
    }

    pub fn left(&mut self) {
        let at = if self.selected.is_empty() {
            self.before(self.caret())
        } else {
            self.selected.start
        };
        self.move_to(at);
    }

    pub fn right(&mut self) {
        let at = if self.selected.is_empty() {
            self.after(self.caret())
        } else {
            self.selected.end
        };
        self.move_to(at);
    }

    pub fn home(&mut self) {
        self.move_to(0);
    }

    pub fn end(&mut self) {
        self.move_to(self.text.len());
    }

    pub fn select_all(&mut self) {
        self.selected = 0..self.text.len();
        self.reversed = false;
    }

    /// Replaces `range` (bytes) with `new` and puts the caret after it. `false`, and nothing
    /// changes, when `range` is not a range of `char` boundaries in the text.
    pub fn replace(&mut self, range: Range<usize>, new: &str) -> bool {
        if range.start > range.end {
            return false;
        }
        let (Some(head), Some(tail)) = (self.text.get(..range.start), self.text.get(range.end..))
        else {
            return false;
        };
        self.text = format!("{head}{new}{tail}");
        let at = range.start + new.len();
        self.selected = at..at;
        self.reversed = false;
        self.marked = None;
        true
    }

    /// Types `new` over the selection.
    pub fn insert(&mut self, new: &str) -> bool {
        self.replace(self.selected(), new)
    }

    /// Deletes the selection, or the `char` before the caret. `false` when there was nothing.
    pub fn backspace(&mut self) -> bool {
        let range = if self.selected.is_empty() {
            self.before(self.caret())..self.caret()
        } else {
            self.selected()
        };
        !range.is_empty() && self.replace(range, "")
    }

    /// Deletes the selection, or the `char` after the caret. `false` when there was nothing.
    pub fn delete(&mut self) -> bool {
        let range = if self.selected.is_empty() {
            self.caret()..self.after(self.caret())
        } else {
            self.selected()
        };
        !range.is_empty() && self.replace(range, "")
    }

    // ---- UTF-16, for the platform input handler -------------------------------------------

    /// The byte offset of UTF-16 offset `units` (the end when past it; inside a surrogate pair,
    /// the end of that `char`).
    pub fn bytes_at_utf16(&self, units: usize) -> usize {
        let mut bytes = 0;
        let mut seen = 0;
        for c in self.text.chars() {
            if seen >= units {
                break;
            }
            seen += c.len_utf16();
            bytes += c.len_utf8();
        }
        bytes
    }

    /// The UTF-16 offset of byte offset `bytes`.
    pub fn utf16_at_bytes(&self, bytes: usize) -> usize {
        let mut seen = 0;
        let mut units = 0;
        for c in self.text.chars() {
            if seen >= bytes {
                break;
            }
            seen += c.len_utf8();
            units += c.len_utf16();
        }
        units
    }

    pub fn bytes_range_of_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.bytes_at_utf16(r.start)..self.bytes_at_utf16(r.end)
    }

    pub fn utf16_range_of_bytes(&self, r: &Range<usize>) -> Range<usize> {
        self.utf16_at_bytes(r.start)..self.utf16_at_bytes(r.end)
    }

    pub fn len_utf16(&self) -> usize {
        self.text.encode_utf16().count()
    }

    pub fn set_selection_utf16(&mut self, r: &Range<usize>) {
        self.selected = self.bytes_range_of_utf16(r);
        self.reversed = false;
    }

    pub fn unmark(&mut self) {
        self.marked = None;
    }

    /// What the input handler replaces: the range it names, else the marked text, else the
    /// selection.
    fn target(&self, range_utf16: Option<&Range<usize>>) -> Range<usize> {
        range_utf16
            .map(|r| self.bytes_range_of_utf16(r))
            .or_else(|| self.marked())
            .unwrap_or_else(|| self.selected())
    }

    /// The input handler inserts committed text.
    pub fn replace_utf16(&mut self, range_utf16: Option<&Range<usize>>, new: &str) -> bool {
        let range = self.target(range_utf16);
        self.replace(range, new)
    }

    /// The input handler inserts text it is still composing: it stays marked, and the selection
    /// is `new_selected_utf16` inside it (the caret after it when `None`).
    pub fn replace_and_mark_utf16(
        &mut self,
        range_utf16: Option<&Range<usize>>,
        new: &str,
        new_selected_utf16: Option<&Range<usize>>,
    ) -> bool {
        let range = self.target(range_utf16);
        if !self.replace(range.clone(), new) {
            return false;
        }
        self.marked = (!new.is_empty()).then(|| range.start..range.start + new.len());
        if let Some(s) = new_selected_utf16 {
            let start = self.utf16_at_bytes(range.start);
            let len = new.encode_utf16().count();
            self.selected =
                self.bytes_range_of_utf16(&(start + s.start.min(len)..start + s.end.min(len)));
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thai: consonants with vowel and tone marks (each its own code point, 3 bytes, 1 unit).
    const THAI: &str = "สวัสดี";
    /// A thumbs-up with a skin tone: two code points, 4 bytes and 2 units each.
    const THUMB: &str = "👍🏽";

    fn at_end(text: &str) -> FieldText {
        let mut t = FieldText::with_all_selected(text.to_owned());
        t.end();
        t
    }

    #[test]
    fn thai_moves_and_deletes_by_code_point() {
        let mut t = at_end(THAI);
        assert_eq!(t.caret(), THAI.len());
        assert_eq!(t.len_utf16(), 6);
        assert!(t.backspace());
        assert_eq!(t.text(), "สวัสด");
        t.home();
        t.right();
        assert_eq!(t.caret(), 3);
        assert!(t.insert("ก"));
        assert_eq!(t.text(), "สกวัสด");
        assert_eq!(t.caret(), 6);
        assert!(t.delete());
        assert_eq!(t.text(), "สกัสด");
        // Every offset the caret visits is a char boundary.
        let mut t = at_end(THAI);
        while t.caret() > 0 {
            t.left();
            assert!(THAI.is_char_boundary(t.caret()));
        }
        assert!(!t.backspace(), "nothing before the start");
    }

    #[test]
    fn emoji_and_utf16_offsets() {
        let text = format!("a{THUMB}b");
        let t = at_end(&text);
        // a(1 byte, 1 unit) 👍(4, 2) 🏽(4, 2) b(1, 1)
        assert_eq!(t.len_utf16(), 6);
        assert_eq!(t.bytes_at_utf16(1), 1);
        assert_eq!(t.bytes_at_utf16(3), 5);
        assert_eq!(t.bytes_at_utf16(5), 9);
        assert_eq!(t.bytes_at_utf16(99), text.len());
        // Inside a surrogate pair: the end of that char, never a byte inside it.
        assert_eq!(t.bytes_at_utf16(2), 5);
        assert_eq!(t.utf16_at_bytes(5), 3);
        assert_eq!(t.utf16_at_bytes(text.len()), 6);
        assert_eq!(t.utf16_range_of_bytes(&(1..9)), 1..5);

        let mut t = at_end(&text);
        t.left();
        assert!(t.backspace(), "deletes the skin tone");
        assert_eq!(t.text(), "a👍b");
        assert!(t.backspace());
        assert_eq!(t.text(), "ab");
    }

    #[test]
    fn replace_ranges_and_the_selection() {
        let mut t = FieldText::with_all_selected("example.com".to_owned());
        assert_eq!(t.selected_text(), Some("example.com"));
        assert!(t.insert("r"), "typing replaces the selection");
        assert_eq!((t.text(), t.caret()), ("r", 1));
        assert!(t.replace_utf16(Some(&(0..1)), THAI));
        assert_eq!(t.text(), THAI);
        // A range that is not on char boundaries is refused and changes nothing.
        assert!(!t.replace(1..2, "x"));
        let (hi, lo) = (4, 2);
        assert!(!t.replace(hi..lo, "x"), "a reversed range");
        assert!(!t.replace(0..99, "x"));
        assert_eq!(t.text(), THAI);
        t.select_all();
        assert!(t.backspace());
        assert_eq!(t.text(), "");
        assert!(!t.delete());
    }

    #[test]
    fn composition_marks_then_commits() {
        let mut t = FieldText::default();
        assert!(t.replace_and_mark_utf16(None, "ส", Some(&(1..1))));
        assert_eq!(t.marked(), Some(0..3));
        assert_eq!(t.selected(), 3..3);
        // The next composition replaces the marked text.
        assert!(t.replace_and_mark_utf16(None, "สวั", None));
        assert_eq!(t.marked(), Some(0..9));
        assert!(t.replace_utf16(None, "สวัส"));
        assert_eq!((t.text(), t.marked()), ("สวัส", None));
        assert_eq!(t.caret(), 12);
        t.set_selection_utf16(&(1..3));
        assert_eq!(t.selected_text(), Some("วั"));
    }
}
