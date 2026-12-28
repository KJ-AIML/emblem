//! The address field's text and caret, as plain data: no GPUI, so it is unit-tested.
//!
//! Offsets are bytes of the UTF-8 text and always fall on `char` boundaries. The platform's input
//! handler speaks UTF-16 code units; the `*_utf16` methods convert. The caret moves and deletes one
//! grapheme cluster (what a person sees as one character: a Thai consonant with its vowel and tone
//! marks, an emoji with its skin tone) at a time (`unicode-segmentation`, extended clusters).
//! Word moves (⌥←/⌥→) step over a run of clusters that start with a letter or a digit, so `.`, `/`
//! and spaces separate words. The `select_*` moves (⇧ held) move the caret and keep the other end
//! of the selection where it was.

use std::borrow::Cow;
use std::ops::Range;

use unicode_segmentation::{GraphemeCursor, UnicodeSegmentation};

/// `text` as a line shows it: the first `max_chars` characters, then "…" when there were more,
/// cut at a grapheme cluster boundary (the cut backs off over a cluster it would split, such as a
/// family of emoji joined by U+200D), so at most `max_chars` characters are kept. `text` itself is
/// not changed (what a copy gives is the whole). Only the start of `text` is looked at, so a
/// 20 MiB address costs what a short one does.
pub fn clip_display(text: &str, max_chars: usize) -> Cow<'_, str> {
    // The first character that is over the cap: none when all of the text fits.
    let Some((cut, _)) = text.char_indices().nth(max_chars) else {
        return Cow::Borrowed(text);
    };
    // The last cluster start at or before it: `cut` itself when it is one.
    let kept = text
        .grapheme_indices(true)
        .map(|(at, _)| at)
        .take_while(|at| *at <= cut)
        .last()
        .unwrap_or(0);
    Cow::Owned(format!("{}…", text.get(..kept).unwrap_or_default()))
}

/// The most characters of the editing buffer that are shaped and drawn in one frame (B10). A
/// buffer over it is drawn through a window of this many characters around the caret.
pub const EDIT_WINDOW_CHARS: usize = 4_096;

/// How far (in characters) `window_around` looks on either side of a cut for a cluster boundary.
const LOOK: usize = 32;

/// The ellipsis that marks a cut side of the window.
pub const ELLIPSIS: &str = "…";

/// Horizontal margin reserved on the right of a single-line box so a `1.5 px` caret at the end of
/// a scrolled line remains visible inside the clipped bounds.
pub const CARET_RESERVE: f32 = 2.0;

/// Horizontal pixel scroll offset (`>= 0.0`) keeping `caret_x` visible inside `view_w` when a
/// shaped line (`line_w`) is wider than the input box.
///
/// Resets to `0.0` when `active_scroll` is `false` (unfocused, empty placeholder, or whole buffer
/// selected), when the full line fits inside `view_w - CARET_RESERVE`, or on degenerate inputs.
pub fn scroll_offset(
    prev_scroll: f32,
    caret_x: f32,
    line_w: f32,
    view_w: f32,
    active_scroll: bool,
) -> f32 {
    if !active_scroll || !line_w.is_finite() || !view_w.is_finite() {
        return 0.0;
    }
    let avail_w = (view_w - CARET_RESERVE).max(0.0);
    if avail_w <= 0.0 || line_w <= avail_w {
        return 0.0;
    }
    let max_scroll = (line_w - avail_w).max(0.0);
    let mut scroll = if prev_scroll.is_finite() {
        prev_scroll.clamp(0.0, max_scroll)
    } else {
        0.0
    };
    let cx = if caret_x.is_finite() {
        caret_x.clamp(0.0, line_w)
    } else {
        0.0
    };
    if cx < scroll {
        scroll = cx;
    } else if cx > scroll + avail_w {
        scroll = cx - avail_w;
    }
    scroll.clamp(0.0, max_scroll)
}

/// Maps a shaped horizontal selection span (`start_x..end_x`) through `-scroll_x` and clips it to
/// `[0.0, view_w]`, returning `None` when the selection is empty or falls completely outside the box.
pub fn clip_selection_span(
    start_x: f32,
    end_x: f32,
    scroll_x: f32,
    view_w: f32,
) -> Option<(f32, f32)> {
    if !start_x.is_finite()
        || !end_x.is_finite()
        || !scroll_x.is_finite()
        || !view_w.is_finite()
        || view_w <= 0.0
    {
        return None;
    }
    let left = (start_x.min(end_x) - scroll_x).max(0.0);
    let right = (start_x.max(end_x) - scroll_x).min(view_w);
    (right > left).then_some((left, right))
}

/// The part of an editing buffer that is shaped and drawn (see `window_around`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Windowed {
    /// The bytes of the buffer that are drawn.
    pub range: Range<usize>,
    /// "…" is drawn before the window (the buffer goes on to the left of it).
    pub start_cut: bool,
    /// "…" is drawn after the window.
    pub end_cut: bool,
    /// The caret, in bytes from the start of `range`; at its edge when the whole buffer is selected
    /// and the caret is off the window.
    pub caret: usize,
    /// The selection, in bytes from the start of `range`, cut to the window.
    pub selection: Range<usize>,
}

impl Windowed {
    /// How many bytes of "…" come before the window in what is shaped.
    fn lead(&self) -> usize {
        if self.start_cut { ELLIPSIS.len() } else { 0 }
    }

    /// What is shaped and drawn: the window of `text`, with "…" on a cut side.
    pub fn shown(&self, text: &str) -> String {
        let window = text.get(self.range.clone()).unwrap_or_default();
        format!(
            "{}{window}{}",
            if self.start_cut { ELLIPSIS } else { "" },
            if self.end_cut { ELLIPSIS } else { "" }
        )
    }

    /// A byte offset of the buffer as an index into what is shaped; an offset outside the window
    /// is the edge of it (the ellipsis is not part of the window).
    pub fn to_shown(&self, buffer: usize) -> usize {
        let at = buffer.clamp(self.range.start, self.range.end);
        self.lead() + (at - self.range.start)
    }

    /// An index into what is shaped (a click, a point) as a byte offset of the buffer: on or before
    /// the leading "…" is the start of the window, on or after the trailing one is its end.
    pub fn to_buffer(&self, shown: usize) -> usize {
        let inside = shown.saturating_sub(self.lead());
        self.range.start + inside.min(self.range.len())
    }
}

/// The part of `text` to shape and draw: all of it when it has at most `limit` characters, else a
/// window of at most `limit` characters around `caret` (half before it and half after, the share
/// one side cannot use going to the other), cut on cluster boundaries so that a cluster such as a
/// family of emoji joined by U+200D is not split, and moved inward so the limit holds. The caret
/// is inside the window, except when the whole buffer is selected: then the window is the start of
/// the text and the caret (at an end of the selection) is clamped to its edge; `selection` is cut to it. Costs `limit` steps, not the length of
/// `text`: the buffer can be megabytes. A cluster longer than `LOOK` characters at a cut is cut
/// through (a base with thousands of combining marks), which is only ugly.
pub fn window_around(text: &str, caret: usize, selection: Range<usize>, limit: usize) -> Windowed {
    let len = text.len();
    // Not a char boundary (no caller passes one): the one before it.
    let mut caret = caret.min(len);
    while !text.is_char_boundary(caret) {
        caret -= 1;
    }
    // Over the limit only if there is a character past `limit`: costs `limit` steps. (No more bytes
    // than the limit is under it whatever they are.)
    let over = len > limit && text.char_indices().nth(limit).is_some();
    if !over {
        return Windowed {
            range: 0..len,
            start_cut: false,
            end_cut: false,
            caret,
            selection,
        };
    }
    // The window is around the caret, except when the whole buffer is selected (⌘L, ⌘A): then it
    // is the start of the text, which is what the field shows when it is not being edited, and the
    // caret (at the end of the selection) is at the edge of the window, not in it.
    let whole = selection.start == 0 && selection.end == len;
    let focus = if whole { 0 } else { caret };
    // Half before the focus and the rest after it; what one side lacks goes to the other.
    let (mut start, before) = step_back(text, focus, limit / 2);
    let (mut end, after) = step_forward(text, focus, limit - limit / 2);
    if before < limit / 2 {
        end = step_forward(text, end, limit / 2 - before).0;
    }
    if after < limit - limit / 2 {
        start = step_back(text, start, limit - limit / 2 - after).0;
    }
    // Cut on cluster boundaries, moving inward so that the limit holds; the focus stays inside
    // (a cluster too long to find a boundary near the cut is cut through).
    let inward_start = if start == 0 {
        0
    } else {
        boundary_after(text, start)
    };
    let inward_end = if end == len {
        len
    } else {
        boundary_before(text, end)
    };
    let start = if inward_start <= focus {
        inward_start
    } else {
        start
    };
    let end = if inward_end >= focus { inward_end } else { end };
    let clamp = |at: usize| at.clamp(start, end) - start;
    Windowed {
        range: start..end,
        start_cut: start > 0,
        end_cut: end < len,
        caret: clamp(caret),
        selection: clamp(selection.start)..clamp(selection.end),
    }
}

/// The byte offset `n` characters before `from` (0 at the most), and how many it stepped.
fn step_back(text: &str, from: usize, n: usize) -> (usize, usize) {
    let head = text.get(..from).unwrap_or_default();
    let mut at = from;
    let mut stepped = 0;
    for (i, _) in head.char_indices().rev().take(n) {
        at = i;
        stepped += 1;
    }
    (at, stepped)
}

/// The byte offset `n` characters after `from` (the end at the most), and how many it stepped.
fn step_forward(text: &str, from: usize, n: usize) -> (usize, usize) {
    let tail = text.get(from..).unwrap_or_default();
    let mut at = from;
    let mut stepped = 0;
    for (i, c) in tail.char_indices().take(n) {
        at = from + i + c.len_utf8();
        stepped += 1;
    }
    (at, stepped)
}

/// The cluster boundaries near `at`: those of the text from `LOOK` characters before it to `LOOK`
/// after it (the cluster rules need a few characters of context, not the whole text), and the
/// start and end of that stretch.
fn boundaries_near(text: &str, at: usize) -> (usize, usize, Vec<usize>) {
    let lo = step_back(text, at, LOOK).0;
    let hi = step_forward(text, at, LOOK).0;
    let local = text.get(lo..hi).unwrap_or_default();
    let starts = local.grapheme_indices(true).map(|(i, _)| lo + i).collect();
    (lo, hi, starts)
}

/// The first cluster boundary at or after `at`; `at` itself when there is none within `LOOK`
/// characters (a cluster that long).
fn boundary_after(text: &str, at: usize) -> usize {
    let (lo, hi, starts) = boundaries_near(text, at);
    // The first start is the stretch's own start, not a boundary unless the text starts there.
    let found = starts
        .into_iter()
        .filter(|b| *b > lo || lo == 0)
        .find(|b| *b >= at);
    match found {
        Some(boundary) => boundary,
        None if hi == text.len() => hi,
        None => at,
    }
}

/// The last cluster boundary at or before `at`; `at` itself when there is none within `LOOK`
/// characters.
fn boundary_before(text: &str, at: usize) -> usize {
    let (lo, _, starts) = boundaries_near(text, at);
    starts
        .into_iter()
        .filter(|b| *b > lo || lo == 0)
        .take_while(|b| *b <= at)
        .last()
        .unwrap_or(at)
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FieldText {
    text: String,
    /// The selection; empty is the caret.
    selected: Range<usize>,
    /// The caret is at the start of the selection.
    reversed: bool,
    /// The text an input method is composing.
    marked: Option<Range<usize>>,
    /// The last edit typed text at the end (not a deletion, a paste or text being composed): the
    /// field may fill in the rest of a site's name (`complete`).
    grew: bool,
    /// Where the text that `complete` filled in starts.
    filled: Option<usize>,
}

impl FieldText {
    /// `text`, all of it selected.
    pub fn with_all_selected(text: String) -> FieldText {
        FieldText {
            selected: 0..text.len(),
            text,
            ..FieldText::default()
        }
    }

    /// `text`, with the caret at the end and nothing selected.
    pub fn at_end(text: String) -> FieldText {
        let end = text.len();
        FieldText {
            selected: end..end,
            text,
            ..FieldText::default()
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

    /// The grapheme boundary before `at` (0 at the start). Found from `at` (`GraphemeCursor`), so
    /// a key costs the same at the end of a long field as at its start.
    pub fn before(&self, at: usize) -> usize {
        let at = at.min(self.text.len());
        let mut cursor = GraphemeCursor::new(at, self.text.len(), true);
        // Not a `char` boundary (no caller passes one): the scan, which cannot fail on it.
        let found = if self.text.is_char_boundary(at) {
            cursor.prev_boundary(&self.text, 0)
        } else {
            Err(unicode_segmentation::GraphemeIncomplete::InvalidOffset)
        };
        match found {
            Ok(found) => found.unwrap_or(0),
            // The cursor has the whole text, so it never asks for more; if it ever did, the scan
            // from the start is the answer.
            Err(_) => self
                .text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .take_while(|i| *i < at)
                .last()
                .unwrap_or(0),
        }
    }

    /// The grapheme boundary after `at` (the end at the end), found from `at`.
    pub fn after(&self, at: usize) -> usize {
        let len = self.text.len();
        let at = at.min(len);
        let mut cursor = GraphemeCursor::new(at, len, true);
        let found = if self.text.is_char_boundary(at) {
            cursor.next_boundary(&self.text, 0)
        } else {
            Err(unicode_segmentation::GraphemeIncomplete::InvalidOffset)
        };
        match found {
            Ok(found) => found.unwrap_or(len),
            Err(_) => self
                .text
                .grapheme_indices(true)
                .map(|(i, g)| i + g.len())
                .find(|end| *end > at)
                .unwrap_or(len),
        }
    }

    /// Does the cluster `g` belong to a word (it starts with a letter or a digit)?
    fn wordy(g: &str) -> bool {
        g.chars().next().is_some_and(char::is_alphanumeric)
    }

    /// The cluster that ends at `end` (`before(end)..end`), or `None` at the start.
    fn cluster_before(&self, end: usize) -> Option<(usize, &str)> {
        if end == 0 {
            return None;
        }
        let start = self.before(end);
        self.text.get(start..end).map(|g| (start, g))
    }

    /// The cluster that starts at `start`, or `None` at the end.
    fn cluster_after(&self, start: usize) -> Option<(usize, &str)> {
        if start >= self.text.len() {
            return None;
        }
        let end = self.after(start);
        self.text.get(start..end).map(|g| (end, g))
    }

    /// The start of the word before `at`: back over what is not a word, then over the word.
    pub fn word_before(&self, at: usize) -> usize {
        let mut k = at.min(self.text.len());
        while let Some((start, g)) = self.cluster_before(k)
            && !Self::wordy(g)
        {
            k = start;
        }
        while let Some((start, g)) = self.cluster_before(k)
            && Self::wordy(g)
        {
            k = start;
        }
        k
    }

    /// The end of the word after `at`: on over what is not a word, then over the word.
    pub fn word_after(&self, at: usize) -> usize {
        let mut k = at;
        while let Some((end, g)) = self.cluster_after(k)
            && !Self::wordy(g)
        {
            k = end;
        }
        let mut word = false;
        while let Some((end, g)) = self.cluster_after(k)
            && Self::wordy(g)
        {
            k = end;
            word = true;
        }
        if word { k } else { self.text.len() }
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

    /// ⌥←: the caret to the start of the word before it (or the selection's start, when there is
    /// one, as a plain ← does).
    pub fn word_left(&mut self) {
        let from = if self.selected.is_empty() {
            self.caret()
        } else {
            self.selected.start
        };
        self.move_to(self.word_before(from));
    }

    /// ⌥→: the caret to the end of the word after it (or after the selection).
    pub fn word_right(&mut self) {
        let from = if self.selected.is_empty() {
            self.caret()
        } else {
            self.selected.end
        };
        self.move_to(self.word_after(from));
    }

    /// The end of the selection that stays put while ⇧ moves the caret.
    fn anchor(&self) -> usize {
        if self.reversed {
            self.selected.end
        } else {
            self.selected.start
        }
    }

    /// Moves the caret to `at` and keeps the anchor: the selection is what lies between them.
    fn select_to(&mut self, at: usize) {
        let at = at.min(self.text.len());
        let anchor = self.anchor();
        self.selected = at.min(anchor)..at.max(anchor);
        self.reversed = at < anchor;
    }

    /// ⇧←, ⇧→, ⇧⌘← (⇧Home), ⇧⌘→ (⇧End), ⇧⌥←, ⇧⌥→: the caret moves, the anchor stays.
    pub fn select_left(&mut self) {
        self.select_to(self.before(self.caret()));
    }

    pub fn select_right(&mut self) {
        self.select_to(self.after(self.caret()));
    }

    pub fn select_home(&mut self) {
        self.select_to(0);
    }

    pub fn select_end(&mut self) {
        self.select_to(self.text.len());
    }

    pub fn select_word_left(&mut self) {
        self.select_to(self.word_before(self.caret()));
    }

    pub fn select_word_right(&mut self) {
        self.select_to(self.word_after(self.caret()));
    }

    pub fn select_all(&mut self) {
        self.selected = 0..self.text.len();
        self.reversed = false;
    }

    /// A press of the primary mouse button at byte offset `at` (a boundary of the text, from the
    /// line's layout): one click puts the caret there (⇧ keeps the anchor and extends the selection
    /// to it), two select the word there, three or more select it all. `true` when a drag from this
    /// press should go on selecting (a single click, with or without ⇧).
    pub fn press(&mut self, at: usize, clicks: usize, shift: bool) -> bool {
        match clicks {
            0 | 1 if shift => self.select_to(at),
            0 | 1 => self.move_to(at),
            2 => self.select_word_at(at),
            _ => self.select_all(),
        }
        clicks <= 1
    }

    /// A drag with the primary button held, now at byte offset `at`: the selection is what lies
    /// between the press and `at`.
    pub fn drag_to(&mut self, at: usize) {
        self.select_to(at);
    }

    /// The word at `at`, a boundary the line's layout gave for a click: the word that starts there
    /// or contains it, else the word that ends there (the click was on its last letter), else
    /// (between marks or spaces) the word after. Nothing selected in an empty text.
    pub fn select_word_at(&mut self, at: usize) {
        let at = at.min(self.text.len());
        let word_follows = self.cluster_after(at).is_some_and(|(_, g)| Self::wordy(g));
        let word_precedes = self.cluster_before(at).is_some_and(|(_, g)| Self::wordy(g));
        let inside = if !word_follows && word_precedes {
            self.before(at)
        } else {
            at
        };
        let end = self.word_after(inside);
        let start = self.word_before(end);
        self.selected = start..end;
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
        self.grew = !new.is_empty() && at == self.text.len();
        self.filled = None;
        true
    }

    /// Types `new` over the selection.
    pub fn insert(&mut self, new: &str) -> bool {
        self.replace(self.selected(), new)
    }

    /// Pastes `new` over the selection: what is pasted is meant as it is, so nothing is filled in.
    pub fn paste(&mut self, new: &str) -> bool {
        let changed = self.insert(new);
        self.grew = false;
        changed
    }

    // ---- filling in the rest of a site's name -----------------------------------------------

    /// May the rest of a site's name be filled in? Only after text was typed at the end: after a
    /// deletion the person wants what is left (so Backspace takes a filled-in part away for good),
    /// and text being composed is not finished.
    pub fn grew(&self) -> bool {
        self.grew
    }

    /// Fills in `rest` after the text and selects it, so the next key types over it. Does nothing
    /// unless `grew` and the caret is still at the end.
    pub fn complete(&mut self, rest: &str) -> bool {
        let at = self.text.len();
        if !self.grew || rest.is_empty() || self.selected != (at..at) {
            return false;
        }
        self.text.push_str(rest);
        self.selected = at..self.text.len();
        self.reversed = false;
        self.filled = Some(at);
        true
    }

    /// Where the filled-in part starts, while it is still selected as it was filled in: not yet the
    /// person's own text.
    fn filled(&self) -> Option<usize> {
        self.filled
            .filter(|at| self.selected == (*at..self.text.len()) && !self.reversed)
    }

    /// What the person typed: the text without a filled-in part they have not taken.
    pub fn typed(&self) -> &str {
        let end = self.filled().unwrap_or(self.text.len());
        self.text.get(..end).unwrap_or(&self.text)
    }

    /// Drops a filled-in part not taken: the input method names a range in what was typed (a held
    /// key's accent), and the rest would stay behind it.
    fn drop_filled(&mut self) {
        if let Some(at) = self.filled() {
            self.text.truncate(at);
            self.selected = at..at;
            self.filled = None;
        }
    }

    /// Deletes the selection, or the cluster before the caret. `false` when there was nothing.
    pub fn backspace(&mut self) -> bool {
        let range = if self.selected.is_empty() {
            self.before(self.caret())..self.caret()
        } else {
            self.selected()
        };
        !range.is_empty() && self.replace(range, "")
    }

    /// Deletes the selection, or the cluster after the caret. `false` when there was nothing.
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
        if range_utf16.is_some() {
            self.drop_filled();
        }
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
        if range_utf16.is_some() {
            self.drop_filled();
        }
        let range = self.target(range_utf16);
        if !self.replace(range.clone(), new) {
            return false;
        }
        self.grew = false;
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

    /// `typed` typed at the end of nothing, with `rest` filled in.
    fn filled(typed: &str, rest: &str) -> FieldText {
        let mut t = FieldText::default();
        assert!(t.insert(typed) && t.complete(rest));
        t
    }

    #[test]
    fn a_filled_in_part_is_selected_and_the_next_key_types_over_it() {
        let mut t = filled("gem", "ini.google.com");
        assert_eq!(t.text(), "gemini.google.com");
        assert_eq!(t.selected_text(), Some("ini.google.com"));
        assert_eq!(t.typed(), "gem");
        assert!(t.insert("s"));
        assert_eq!((t.text(), t.typed(), t.grew()), ("gems", "gems", true));
    }

    #[test]
    fn a_deletion_takes_the_filled_in_part_away_and_nothing_is_filled_in_again() {
        for delete in [FieldText::backspace, FieldText::delete] {
            let mut t = filled("gem", "ini.google.com");
            assert!(delete(&mut t));
            assert_eq!((t.text(), t.typed(), t.grew()), ("gem", "gem", false));
            assert!(!t.complete("ini.google.com"));
            assert_eq!(t.text(), "gem");
        }
    }

    #[test]
    fn moving_the_caret_takes_the_filled_in_part() {
        for go in [FieldText::right, FieldText::end, FieldText::left] {
            let mut t = filled("gem", "ini.google.com");
            go(&mut t);
            assert_eq!(t.typed(), "gemini.google.com");
            assert_eq!(t.selected_text(), None);
        }
    }

    #[test]
    fn only_text_typed_at_the_end_is_filled_in() {
        let mut t = FieldText::at_end("gem".to_owned());
        assert!(!t.complete("ini"), "a draft put back");
        t.home();
        assert!(t.insert("a"));
        assert!(!t.complete("x"), "typed at the start");
        let mut t = FieldText::default();
        assert!(t.paste("gem"));
        assert!(!t.complete("ini"), "pasted");
        assert!(t.replace_and_mark_utf16(None, "i", None));
        assert!(!t.complete("ni"), "being composed");
        assert!(t.replace_utf16(None, "i"));
        assert!(t.complete("ni"), "composed and committed");
        let mut t = filled("gem", "ini");
        assert!(!t.complete("x"), "already filled in");
        t.home();
        assert!(!t.complete("x"), "the caret is not at the end");
    }

    /// macOS's held-key accents replace the letter by its range while the rest is filled in.
    #[test]
    fn an_edit_of_what_was_typed_by_its_range_drops_the_filled_in_part() {
        let mut t = filled("cafe", ".example");
        assert!(t.replace_utf16(Some(&(3..4)), "\u{e9}"));
        assert_eq!((t.text(), t.typed()), ("caf\u{e9}", "caf\u{e9}"));
        let mut t = filled("cafe", ".example");
        assert!(t.replace_and_mark_utf16(Some(&(3..4)), "\u{b4}", None));
        assert_eq!(t.text(), "caf\u{b4}");
    }

    fn picked(text: &str, at: usize) -> &str {
        let mut t = FieldText::with_all_selected(text.to_owned());
        t.select_word_at(at);
        &text[t.selected()]
    }

    #[test]
    fn a_double_click_selects_the_word_under_it() {
        let url = "localhost:8090";
        assert_eq!(picked(url, 12), "8090");
        assert_eq!(picked(url, 10), "8090", "on the first digit");
        assert_eq!(picked(url, 14), "8090", "past the last letter of the text");
        assert_eq!(picked(url, 3), "localhost");
        assert_eq!(picked(url, 0), "localhost");
        assert_eq!(
            picked(url, 9),
            "localhost",
            "the click was on the last letter of it"
        );
        assert_eq!(
            picked("foo bar", 3),
            "foo",
            "the last letter, not the next word"
        );
        assert_eq!(picked("foo bar", 4), "bar");
        assert_eq!(picked("a  b", 2), "b", "between spaces: the word after");
        assert_eq!(picked("", 0), "");
        assert_eq!(
            picked("abc", 99),
            "abc",
            "an offset past the end is the end"
        );
        // A word of marks and letters in one cluster string stays whole.
        assert_eq!(picked(THAI, 6), THAI);
    }

    #[test]
    fn a_press_places_the_caret_shift_extends_and_more_clicks_select_more() {
        let mut t = FieldText::with_all_selected("localhost:8090".to_owned());
        assert!(
            t.press(5, 1, false),
            "a single click may be followed by a drag"
        );
        assert_eq!((t.selected(), t.caret()), (5..5, 5));
        // A drag to the right and then back past the press: the anchor stays at 5.
        t.drag_to(9);
        assert_eq!((t.selected(), t.caret()), (5..9, 9));
        t.drag_to(1);
        assert_eq!((t.selected(), t.caret()), (1..5, 1));
        // ⇧-click extends from the same anchor; a drag after it goes on from there.
        let mut t = FieldText::with_all_selected("localhost:8090".to_owned());
        t.press(4, 1, false);
        assert!(t.press(10, 1, true));
        assert_eq!(t.selected(), 4..10);
        // Two clicks select the word, three the whole line; neither starts a drag.
        let mut t = FieldText::with_all_selected("localhost:8090".to_owned());
        assert!(!t.press(12, 2, false));
        assert_eq!(&"localhost:8090"[t.selected()], "8090");
        assert!(!t.press(12, 3, false));
        assert_eq!(t.selected(), 0..14);
        // Typing after a selection made by the mouse replaces it.
        let mut t = FieldText::with_all_selected("localhost:8090".to_owned());
        t.press(12, 2, false);
        let range = t.selected();
        assert!(t.replace(range, ""));
        assert_eq!(t.text(), "localhost:");
    }

    /// A family of four: seven code points (four people, three joiners), 25 bytes, one cluster.
    const FAMILY: &str = "👨\u{200d}👩\u{200d}👧\u{200d}👦";

    #[test]
    fn a_long_text_is_clipped_to_the_cap_with_an_ellipsis_on_a_cluster_boundary() {
        let cap = 2_048;
        // Short text is not touched, and not copied.
        assert_eq!(
            clip_display("https://a.example/", cap),
            "https://a.example/"
        );
        assert!(matches!(
            clip_display("abc", cap),
            std::borrow::Cow::Borrowed(_)
        ));
        let exact = "a".repeat(cap);
        assert_eq!(clip_display(&exact, cap), exact);
        // One more character, and it is cut: `cap` characters then "…".
        let over = "a".repeat(cap + 1);
        let clipped = clip_display(&over, cap);
        assert_eq!(clipped.chars().count(), cap + 1);
        assert!(clipped.ends_with("a…"));
        // 20 MiB of address: the same, and nothing past the cap is looked at.
        let huge = "a".repeat(20 << 20);
        let clipped = clip_display(&huge, cap);
        assert_eq!(clipped.chars().count(), cap + 1);
        assert_eq!(&clipped[..cap], &huge[..cap]);
        // A family emoji across the cut is left out whole, never split: the cut would fall after its
        // second code point (2,046 letters, then the family: the 2,048th character is its second).
        let text = format!("{}{FAMILY}{}", "a".repeat(cap - 2), "b".repeat(100));
        let clipped = clip_display(&text, cap);
        assert_eq!(clipped, format!("{}…", "a".repeat(cap - 2)));
        // ...and one that ends exactly at the cap stays whole.
        let text = format!("{}{FAMILY}{}", "a".repeat(cap - 7), "b".repeat(100));
        assert_eq!(
            clip_display(&text, cap),
            format!("{}{FAMILY}…", "a".repeat(cap - 7))
        );
        // A cut that is a boundary needs no backing off, whatever the characters are (3-byte
        // letters here: the cap counts characters, not bytes).
        let thai = THAI.repeat(1_000);
        let clipped = clip_display(&thai, cap);
        assert!(clipped.ends_with('…'));
        assert!(clipped.chars().count() <= cap + 1);
        // Nothing to show is nothing, and a zero cap is only the ellipsis.
        assert_eq!(clip_display("", cap), "");
        assert_eq!(clip_display("abc", 0), "…");
    }

    fn at_end(text: &str) -> FieldText {
        let mut t = FieldText::with_all_selected(text.to_owned());
        t.end();
        t
    }

    /// Task 17: the caret moves and deletes by grapheme cluster. "สวัสดี" is four: ส, วั, ส, ดี.
    #[test]
    fn thai_moves_and_deletes_by_grapheme_cluster() {
        let mut t = at_end(THAI);
        assert_eq!(t.caret(), THAI.len());
        assert_eq!(t.len_utf16(), 6);
        assert!(t.backspace(), "ดี goes whole");
        assert_eq!(t.text(), "สวัส");
        t.home();
        t.right();
        assert_eq!(t.caret(), 3);
        t.right();
        assert_eq!(t.caret(), 9, "วั is one step");
        assert!(t.insert("ก"));
        assert_eq!(t.text(), "สวักส");
        assert!(t.delete());
        assert_eq!(t.text(), "สวัก");
        // Every offset the caret visits is a cluster boundary: four steps back to the start.
        let mut t = at_end(THAI);
        let mut steps = 0;
        while t.caret() > 0 {
            t.left();
            steps += 1;
            assert!(THAI.is_char_boundary(t.caret()));
        }
        assert_eq!(steps, 4);
        assert!(!t.backspace(), "nothing before the start");
    }

    // ---- Task 17a fix round 1 (m-8): local cluster bounds -------------------------------------

    /// The first versions, which scanned the clusters from the start of the text: what the local
    /// bounds must still answer.
    fn scan_before(text: &str, at: usize) -> usize {
        text.grapheme_indices(true)
            .map(|(i, _)| i)
            .take_while(|i| *i < at)
            .last()
            .unwrap_or(0)
    }

    fn scan_after(text: &str, at: usize) -> usize {
        text.grapheme_indices(true)
            .map(|(i, g)| i + g.len())
            .find(|end| *end > at)
            .unwrap_or(text.len())
    }

    fn scan_word_before(text: &str, at: usize) -> usize {
        let clusters: Vec<(usize, &str)> = text
            .grapheme_indices(true)
            .take_while(|(i, _)| *i < at)
            .collect();
        let mut k = clusters.len();
        while k > 0
            && clusters
                .get(k - 1)
                .is_some_and(|(_, g)| !FieldText::wordy(g))
        {
            k -= 1;
        }
        while k > 0
            && clusters
                .get(k - 1)
                .is_some_and(|(_, g)| FieldText::wordy(g))
        {
            k -= 1;
        }
        clusters.get(k).map_or(0, |(i, _)| *i)
    }

    fn scan_word_after(text: &str, at: usize) -> usize {
        let mut clusters = text
            .grapheme_indices(true)
            .filter(|(i, _)| *i >= at)
            .peekable();
        while clusters.next_if(|(_, g)| !FieldText::wordy(g)).is_some() {}
        let mut end = None;
        while let Some((i, g)) = clusters.next_if(|(_, g)| FieldText::wordy(g)) {
            end = Some(i + g.len());
        }
        end.unwrap_or(text.len())
    }

    /// The hard cases: a family emoji (ZWJ), flags (regional indicators in pairs), CRLF, Hangul
    /// jamo, combining marks, Thai, a skin tone, and an address.
    const HARD: &[&str] = &[
        "a\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}\u{200D}\u{1F466}b",
        "\u{1F1EB}\u{1F1F7}\u{1F1E9}\u{1F1EA}\u{1F1EF}",
        "a\r\nb\r\r\n\nc",
        "\u{1100}\u{1161}\u{11A8}\u{AC00}\u{11A8} x",
        "e\u{301}\u{302}e a\u{20DD}.",
        "สวัสดี ครับ",
        "a👍🏽 b👍",
        "https://docs.example.com/a-b c?q=1#x",
        "",
        "...//  ",
    ];

    #[test]
    fn local_bounds_answer_what_the_scan_did() {
        for text in HARD {
            let t = FieldText::with_all_selected((*text).to_owned());
            let chars: Vec<usize> = text
                .char_indices()
                .map(|(i, _)| i)
                .chain([text.len()])
                .collect();
            for at in &chars {
                assert_eq!(
                    t.before(*at),
                    scan_before(text, *at),
                    "before {at} in {text:?}"
                );
                assert_eq!(
                    t.after(*at),
                    scan_after(text, *at),
                    "after {at} in {text:?}"
                );
            }
            let clusters: Vec<usize> = text
                .grapheme_indices(true)
                .map(|(i, _)| i)
                .chain([text.len()])
                .collect();
            for at in &clusters {
                assert_eq!(
                    t.word_before(*at),
                    scan_word_before(text, *at),
                    "word_before {at} in {text:?}"
                );
                assert_eq!(
                    t.word_after(*at),
                    scan_word_after(text, *at),
                    "word_after {at} in {text:?}"
                );
            }
        }
    }

    /// A key at the end of a long field costs what it costs near the caret, not the whole text:
    /// 200 steps back and 200 word steps at the end of a 1 MB field. The bound is very wide (the
    /// scan from the start took about 40 ms per key on 1 MB in a debug build, 16 s here; the local
    /// bounds take a few ms in all).
    #[test]
    fn caret_moves_do_not_rescan_a_long_field() {
        let text = "word ".repeat(200_000);
        let mut t = at_end(&text);
        let started = std::time::Instant::now();
        for _ in 0..200 {
            t.left();
        }
        assert_eq!(t.caret(), text.len() - 200);
        for _ in 0..200 {
            t.word_left();
        }
        assert!(t.backspace());
        let took = started.elapsed();
        assert!(took < std::time::Duration::from_secs(3), "{took:?}");
    }

    #[test]
    fn shift_moves_extend_the_selection_from_its_anchor() {
        let mut t = at_end("abc def");
        t.select_left();
        t.select_left();
        assert_eq!((t.selected(), t.caret()), (5..7, 5));
        assert_eq!(t.selected_text(), Some("ef"));
        t.select_right();
        assert_eq!((t.selected(), t.caret()), (6..7, 6));
        t.select_right();
        assert_eq!((t.selected(), t.caret()), (7..7, 7), "back to the caret");
        t.select_home();
        assert_eq!((t.selected(), t.caret()), (0..7, 0));
        // Past the anchor: the selection flips to the other side.
        t.home();
        t.right();
        t.right();
        t.select_left();
        t.select_left();
        t.select_left();
        assert_eq!((t.selected(), t.caret()), (0..2, 0), "stops at the start");
        t.select_end();
        assert_eq!((t.selected(), t.caret()), (2..7, 7));
        // An emoji with its skin tone is one step.
        let text = format!("a{THUMB}");
        let mut t = at_end(&text);
        t.select_left();
        assert_eq!(t.selected_text(), Some(THUMB));
        // A plain move ends the selection at its side.
        t.left();
        assert_eq!((t.selected(), t.caret()), (1..1, 1));
    }

    #[test]
    fn word_moves_stop_at_dots_slashes_and_spaces() {
        let text = "https://docs.example.com/a-b c";
        let mut t = at_end(text);
        let mut stops = Vec::new();
        while t.caret() > 0 {
            t.word_left();
            stops.push(t.caret());
        }
        assert_eq!(stops, [29, 27, 25, 21, 13, 8, 0]);
        let mut stops = Vec::new();
        while t.caret() < text.len() {
            t.word_right();
            stops.push(t.caret());
        }
        assert_eq!(stops, [5, 12, 20, 24, 26, 28, 30]);
        // Thai: a word of clusters is one step, its marks included.
        let mut t = at_end(&format!("ab {THAI}"));
        t.word_left();
        assert_eq!(t.caret(), 3);
        t.select_word_right();
        assert_eq!(t.selected_text(), Some(THAI));
        t.select_word_left();
        t.select_word_left();
        assert_eq!((t.selected(), t.caret()), (0..3, 0));
        // Nothing but punctuation: to the ends.
        let mut t = at_end("../");
        t.word_left();
        assert_eq!(t.caret(), 0);
        t.word_right();
        assert_eq!(t.caret(), 3);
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
        assert_eq!(t.caret(), 9, "the thumb and its skin tone are one step");
        assert!(t.backspace(), "deletes the thumb with its skin tone");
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

    /// The family's cluster boundaries in `text`, as the whole text says them.
    fn cluster_starts(text: &str) -> std::collections::BTreeSet<usize> {
        text.grapheme_indices(true)
            .map(|(i, _)| i)
            .chain(std::iter::once(text.len()))
            .collect()
    }

    /// B10: a buffer over the limit is shaped through a window of at most the limit around the
    /// caret, wherever the caret is, and the caret and the selection stay inside it.
    #[test]
    fn a_huge_buffer_is_drawn_through_a_window_of_at_most_the_limit_around_the_caret() {
        // 20 MiB: the window is the limit, not the buffer, and costs what a small buffer does.
        let text = "ab".repeat(10 << 20);
        let len = text.len();
        for (name, caret) in [("start", 0), ("middle", len / 2), ("end", len)] {
            let w = window_around(&text, caret, caret..caret, EDIT_WINDOW_CHARS);
            let chars = text[w.range.clone()].chars().count();
            assert!(chars <= EDIT_WINDOW_CHARS, "{name}: {chars} characters");
            assert!(
                chars >= EDIT_WINDOW_CHARS - 2 * LOOK,
                "{name}: only {chars} characters"
            );
            assert!(
                w.range.start <= caret && caret <= w.range.end,
                "{name}: {w:?}"
            );
            assert_eq!(w.caret, caret - w.range.start, "{name}");
            assert_eq!(w.selection, w.caret..w.caret, "{name}");
            assert_eq!(w.start_cut, w.range.start > 0, "{name}");
            assert_eq!(w.end_cut, w.range.end < len, "{name}");
            // At the ends the window is all on one side of the caret.
            if name == "start" {
                assert_eq!((w.range.start, w.start_cut, w.end_cut), (0, false, true));
            }
            if name == "end" {
                assert_eq!((w.range.end, w.start_cut, w.end_cut), (len, true, false));
            }
            if name == "middle" {
                assert!(w.start_cut && w.end_cut);
                // About half on each side.
                assert!(
                    w.caret.abs_diff(w.range.len() - w.caret) <= 2 * LOOK,
                    "{w:?}"
                );
            }
        }
        // A selection that is much larger than the window is cut to it, and stays ordered.
        let w = window_around(&text, len / 2, 0..len, EDIT_WINDOW_CHARS);
        assert_eq!(w.selection, 0..w.range.len());
        // A selection that ends in the window and starts far before it.
        let caret = len / 2;
        let w = window_around(&text, caret, 10..caret + 5, EDIT_WINDOW_CHARS);
        assert_eq!(w.selection, 0..(caret + 5 - w.range.start));
        // Multi-byte text: the window is in characters, not bytes, and on char boundaries.
        let kanji = "漢字".repeat(100_000);
        let caret = kanji.len() / 2 - kanji.len() / 2 % 3;
        let w = window_around(&kanji, caret, caret..caret, EDIT_WINDOW_CHARS);
        assert!(kanji.is_char_boundary(w.range.start) && kanji.is_char_boundary(w.range.end));
        assert!(kanji[w.range.clone()].chars().count() <= EDIT_WINDOW_CHARS);
    }

    /// R-8: ⌘L selects the whole address and puts the caret at its end; the field then shows the
    /// START of it (what it shows when it is not being edited), not the 4,096 characters before the
    /// caret. Only a selection of the whole buffer does this: with a caret, or a part selected, the
    /// window is around the caret as before.
    #[test]
    fn a_buffer_that_is_all_selected_is_windowed_from_its_start() {
        let head = "https://a.example/?";
        let text = format!("{head}{}", "q".repeat(20 << 20));
        let len = text.len();
        let w = window_around(&text, len, 0..len, EDIT_WINDOW_CHARS);
        assert_eq!(w.range.start, 0);
        assert!(!w.start_cut && w.end_cut, "{w:?}");
        assert!(text[w.range.clone()].starts_with(head));
        let chars = text[w.range.clone()].chars().count();
        assert!(
            (EDIT_WINDOW_CHARS - 64..=EDIT_WINDOW_CHARS).contains(&chars),
            "{chars}"
        );
        // Everything drawn is selected, and the caret (at the end, off the window) is at its edge.
        assert_eq!(w.selection, 0..w.range.len());
        assert_eq!(w.caret, w.range.len());
        // The same with the caret at the start (a selection made backwards).
        let back = window_around(&text, 0, 0..len, EDIT_WINDOW_CHARS);
        assert_eq!((back.range.clone(), back.caret), (w.range.clone(), 0));
        // A selection of all but one character, or an empty one, is around the caret.
        let part = window_around(&text, len, 1..len, EDIT_WINDOW_CHARS);
        assert_eq!(part.range.end, len);
        assert!(part.start_cut && !part.end_cut, "{part:?}");
        let at_end = window_around(&text, len, len..len, EDIT_WINDOW_CHARS);
        assert_eq!(at_end.range, part.range);
        // A buffer at or under the limit is still whole, selected or not.
        let small = window_around("short", 5, 0..5, EDIT_WINDOW_CHARS);
        assert_eq!(
            (small.range, small.start_cut, small.end_cut),
            (0..5, false, false)
        );
    }

    /// B10: a buffer at or under the limit is drawn whole, with no ellipsis; one character more is
    /// windowed.
    #[test]
    fn a_buffer_at_or_under_the_limit_is_returned_unchanged() {
        for text in [
            "",
            "a",
            "https://a.example/path",
            &"x".repeat(EDIT_WINDOW_CHARS),
        ] {
            for caret in [0, text.len() / 2, text.len()] {
                let selection = 0..caret;
                let w = window_around(text, caret, selection.clone(), EDIT_WINDOW_CHARS);
                assert_eq!(
                    w,
                    Windowed {
                        range: 0..text.len(),
                        start_cut: false,
                        end_cut: false,
                        caret,
                        selection,
                    }
                );
            }
        }
        // Characters are what count, not bytes: a text of limit multi-byte characters is whole.
        let wide = "é".repeat(EDIT_WINDOW_CHARS);
        let w = window_around(&wide, 0, 0..0, EDIT_WINDOW_CHARS);
        assert_eq!(
            (w.range, w.start_cut, w.end_cut),
            (0..wide.len(), false, false)
        );
        // One more character and it is a window.
        let over = "x".repeat(EDIT_WINDOW_CHARS + 1);
        let w = window_around(&over, 0, 0..0, EDIT_WINDOW_CHARS);
        assert_eq!(
            (w.range, w.start_cut, w.end_cut),
            (0..EDIT_WINDOW_CHARS, false, true)
        );
    }

    /// B10: a cluster at either cut is never split: a family of four joined by U+200D, placed so
    /// that the raw cut falls at every place inside it.
    #[test]
    fn a_cluster_at_the_cut_is_never_split() {
        let limit = 200;
        for family_at in 0..FAMILY.chars().count() + 4 {
            // The caret is in the middle; the family sits on the start cut, then on the end cut.
            for side in ["start", "end"] {
                let before = 500;
                let after = 500;
                let cut_from_caret = limit / 2;
                let offset = match side {
                    "start" => before - cut_from_caret + family_at - 3,
                    _ => before + cut_from_caret + family_at - 3,
                };
                let mut chars: Vec<char> = "a".repeat(before + after).chars().collect();
                let family: Vec<char> = FAMILY.chars().collect();
                for (k, c) in family.iter().enumerate() {
                    chars[offset + k] = *c;
                }
                let text: String = chars.iter().collect();
                // The caret is `before` characters in (all of them are `a` or in the family, and
                // the family is far from it).
                let caret = text
                    .char_indices()
                    .nth(before)
                    .map_or(text.len(), |(i, _)| i);
                let w = window_around(&text, caret, caret..caret, limit);
                let starts = cluster_starts(&text);
                assert!(
                    starts.contains(&w.range.start),
                    "{side} {family_at}: start {w:?}"
                );
                assert!(
                    starts.contains(&w.range.end),
                    "{side} {family_at}: end {w:?}"
                );
                assert!(
                    text[w.range.clone()].chars().count() <= limit,
                    "{side} {family_at}"
                );
                assert!(w.range.start <= caret && caret <= w.range.end);
            }
        }
        // A cluster that is far longer than the lookahead (a base with thousands of combining
        // marks) cannot be kept whole: the cut falls inside it, but the caret is in the window
        // and the window is still at most the limit.
        let long = format!("a{}b", "\u{301}".repeat(10_000));
        let caret = long.len() / 2 - (long.len() / 2) % 2;
        let caret = (0..=caret)
            .rev()
            .find(|c| long.is_char_boundary(*c))
            .unwrap_or(0);
        let w = window_around(&long, caret, caret..caret, limit);
        assert!(w.range.start <= caret && caret <= w.range.end, "{w:?}");
        assert!(long[w.range.clone()].chars().count() <= limit);
    }

    /// B10: the offsets map both ways, through the ellipsis, for the shaped text.
    #[test]
    fn offsets_map_between_the_buffer_and_what_is_shaped() {
        let text = "0123456789".repeat(100);
        let caret = 500;
        let w = window_around(&text, caret, caret..caret, 100);
        assert!(w.start_cut && w.end_cut);
        let shown = w.shown(&text);
        assert!(shown.starts_with(ELLIPSIS) && shown.ends_with(ELLIPSIS));
        assert_eq!(shown.chars().count(), 100 + 2);
        // The caret, in the buffer, is the same character in what is shaped.
        let at = w.to_shown(caret);
        assert_eq!(shown[at..].chars().next(), text[caret..].chars().next());
        // And back, for every offset of the window; the ellipsis ends map to the window's ends.
        for buffer in w.range.clone() {
            assert_eq!(w.to_buffer(w.to_shown(buffer)), buffer);
        }
        assert_eq!(w.to_buffer(0), w.range.start);
        assert_eq!(w.to_buffer(ELLIPSIS.len() - 1), w.range.start);
        assert_eq!(w.to_buffer(shown.len()), w.range.end);
        assert_eq!(w.to_buffer(shown.len() - 1), w.range.end);
        // An offset outside the window is the edge of it.
        assert_eq!(w.to_shown(0), ELLIPSIS.len());
        assert_eq!(w.to_shown(text.len()), shown.len() - ELLIPSIS.len());
        // A whole buffer maps to itself.
        let whole = window_around("abc", 1, 1..1, 100);
        assert_eq!(whole.shown("abc"), "abc");
        assert_eq!((whole.to_shown(2), whole.to_buffer(2)), (2, 2));
    }

    #[test]
    fn scroll_offset_tracks_caret_and_resets_when_whole_or_unfocused() {
        // Short line fits: zero scroll regardless of previous offset.
        assert_eq!(scroll_offset(120.0, 200.0, 400.0, 528.0, true), 0.0);

        // Long line focused at end (`line_w = 900`, `view_w = 528`, `avail = 526`): scrolls right.
        let end_scroll = scroll_offset(0.0, 900.0, 900.0, 528.0, true);
        assert!((end_scroll - 374.0).abs() < 1e-4, "got {end_scroll}");

        // Caret moves left inside already-visible window: scroll stays steady.
        assert_eq!(scroll_offset(end_scroll, 600.0, 900.0, 528.0, true), 374.0);

        // Caret steps past the left visible edge: scroll tracks left cleanly.
        assert_eq!(scroll_offset(end_scroll, 300.0, 900.0, 528.0, true), 300.0);

        // Widening the box shrinks `max_scroll` so trailing space closes up.
        assert_eq!(scroll_offset(374.0, 600.0, 900.0, 800.0, true), 102.0);

        // Unfocused, placeholder, or Ctrl+A / Ctrl+L whole-buffer selection shows the head (`0.0`).
        assert_eq!(scroll_offset(374.0, 900.0, 900.0, 528.0, false), 0.0);

        // Degenerate / non-finite values never propagate NaN.
        assert_eq!(scroll_offset(f32::NAN, 10.0, 900.0, 528.0, true), 0.0);
        assert_eq!(scroll_offset(10.0, 10.0, f32::INFINITY, 528.0, true), 0.0);
        assert_eq!(scroll_offset(10.0, 10.0, 900.0, 1.0, true), 0.0);
    }

    #[test]
    fn clip_selection_span_bounds_and_culls_offscreen_ranges() {
        assert_eq!(
            clip_selection_span(50.0, 850.0, 200.0, 528.0),
            Some((0.0, 528.0))
        );
        // Reversed range (`end < start`) still orders properly and clips left.
        assert_eq!(
            clip_selection_span(420.0, 100.0, 200.0, 528.0),
            Some((0.0, 220.0))
        );
        // Entirely to the left or right of the visible box is culled.
        assert_eq!(clip_selection_span(0.0, 150.0, 200.0, 528.0), None);
        assert_eq!(clip_selection_span(750.0, 900.0, 200.0, 528.0), None);
        assert_eq!(clip_selection_span(250.0, 250.0, 0.0, 528.0), None);
    }
}
