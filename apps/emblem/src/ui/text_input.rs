//! A single-line text input for the dialog banner (`dialog_banner`): a prompt's answer, a user
//! name, a password. Its text and caret maths are the address field's (`FieldText`); keys are
//! bound in the `INPUT_CONTEXT` key context only, with the field's own actions.
//!
//! A `masked` input (a password) draws a dot per character, and cannot be copied or cut from. Its
//! text never leaves it except through `text()`, which the banner reads once, to answer.
//!
//! The line shapes what it draws on every frame, so it never shapes a long text whole: an input that
//! is not masked draws a window of at most `EDIT_WINDOW_CHARS` characters around the caret (the
//! address field's rule, `field_text::window_around`), with "…" on a cut side, and places the caret,
//! the selection and the mouse through the window's offset (`shown_line`). The text itself is never
//! cut: editing, copy and `text()` use all of it. (A 2 MiB paste into the new-tab page's search
//! box used to be shaped whole every frame: P6 review theme M3.)

use std::ops::Range;

use gpui::{
    App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler, Entity,
    EntityInputHandler, EventEmitter, FocusHandle, GlobalElementId, LayoutId, MouseButton,
    MouseDownEvent, PaintQuad, Pixels, ShapedLine, SharedString, Style, TextAlign, TextRun,
    UTF16Selection, Window, div, fill, point, prelude::*, px, relative, size,
};

use crate::app::{EditCopy, EditCut, EditPaste, EditSelectAll};
use crate::ui::field::{Backspace, Cancel, Delete, End, FocusPage, Home, Left, Right, Submit};
use crate::ui::field_text::{EDIT_WINDOW_CHARS, FieldText, Windowed, window_around};
use crate::ui::guarded;
use crate::ui::theme::Theme;
use crate::wiring::log;

/// The key context of a dialog input (its keys are bound only there).
pub const INPUT_CONTEXT: &str = "EmblemInput";

/// The dot a masked input draws for each character.
const DOT: char = '\u{2022}';

/// What happened in an input, for the banner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputEvent {
    /// Enter.
    Submit,
    /// Escape.
    Cancel,
    /// Tab: the next input.
    Next,
}

pub struct TextInput {
    focus: FocusHandle,
    buf: FieldText,
    masked: bool,
    placeholder: &'static str,
    /// How wide the box is drawn (a dialog's inputs: `DEFAULT_WIDTH`).
    width: Pixels,
    /// The large look (`large`): 17 point text that fills its row, with no box of its own.
    large: bool,
    layout: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    /// The window of the text that `layout` was shaped from (`shown_line`): the offsets the platform
    /// asks about are the text's, the line's are the window's.
    windowed: Option<Windowed>,
}

/// The width of an input, unless `TextInput::width` says another.
pub const DEFAULT_WIDTH: f32 = 200.;

/// What the line shapes for `buf`: a dot per character when `masked`, else the text, or a window of
/// at most `EDIT_WINDOW_CHARS` characters around the caret when it is longer (or from its start
/// when all of it is selected), with "…" on a cut side. The window is `Some` for a text that is not
/// masked, even when it is the whole text (then the offsets map to themselves). Costs the window,
/// not the length of the text.
pub(crate) fn shown_line(buf: &FieldText, masked: bool) -> (String, Option<Windowed>) {
    if masked {
        return (buf.text().chars().map(|_| DOT).collect(), None);
    }
    let window = window_around(buf.text(), buf.caret(), buf.selected(), EDIT_WINDOW_CHARS);
    (window.shown(buf.text()), Some(window))
}

/// A byte offset `at` of the text of `buf` as an offset into what `shown_line` made of it, `cut`
/// being the window it returned.
fn shown_index_of(buf: &FieldText, masked: bool, cut: Option<&Windowed>, at: usize) -> usize {
    if masked {
        let chars = buf.text().get(..at).map_or(0, |s| s.chars().count());
        chars * DOT.len_utf8()
    } else {
        cut.map_or(at, |w| w.to_shown(at))
    }
}

impl EventEmitter<InputEvent> for TextInput {}

impl TextInput {
    /// An input holding `text`, all of it selected; `masked` for a password.
    pub fn new(
        text: String,
        masked: bool,
        placeholder: &'static str,
        cx: &mut Context<TextInput>,
    ) -> TextInput {
        TextInput {
            focus: cx.focus_handle(),
            buf: FieldText::with_all_selected(text),
            masked,
            placeholder,
            width: px(DEFAULT_WIDTH),
            large: false,
            layout: None,
            bounds: None,
            windowed: None,
        }
    }

    /// The same input, drawn `width` wide (the history page's search).
    pub fn width(mut self, width: Pixels) -> TextInput {
        self.width = width;
        self
    }

    /// The same input, drawn large (the new-tab page's search): 17 point text that fills the row
    /// it is in, with no box, border or padding of its own (the page draws the card around it).
    pub fn large(mut self) -> TextInput {
        self.large = true;
        self
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// What is typed.
    pub fn text(&self) -> &str {
        self.buf.text()
    }

    /// Selects all of the text, so the next key replaces it (the find bar, on ⌘F).
    pub fn select_all_text(&mut self, cx: &mut Context<TextInput>) {
        self.buf.select_all();
        cx.notify();
    }

    /// Forgets what is typed (after it was sent).
    pub fn clear(&mut self, cx: &mut Context<TextInput>) {
        self.buf = FieldText::default();
        cx.notify();
    }

    /// A byte offset of the text as a byte offset of what is drawn (`shown_line`'s window, or the
    /// dots).
    fn shown_index(&self, at: usize) -> usize {
        shown_index_of(&self.buf, self.masked, self.windowed.as_ref(), at)
    }

    fn changed(&mut self, cx: &mut Context<TextInput>) {
        cx.notify();
    }

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<TextInput>) {
        self.buf.backspace();
        self.changed(cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<TextInput>) {
        self.buf.delete();
        self.changed(cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<TextInput>) {
        self.buf.left();
        cx.notify();
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<TextInput>) {
        self.buf.right();
        cx.notify();
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<TextInput>) {
        self.buf.home();
        cx.notify();
    }

    fn end_of_line(&mut self, _: &End, _: &mut Window, cx: &mut Context<TextInput>) {
        self.buf.end();
        cx.notify();
    }

    fn select_all(&mut self, _: &EditSelectAll, _: &mut Window, cx: &mut Context<TextInput>) {
        self.buf.select_all();
        cx.notify();
    }

    fn copy(&mut self, _: &EditCopy, _: &mut Window, cx: &mut Context<TextInput>) {
        if self.masked {
            return; // a password is never copied
        }
        if let Some(text) = self.buf.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        }
    }

    fn cut(&mut self, _: &EditCut, _: &mut Window, cx: &mut Context<TextInput>) {
        if self.masked {
            return;
        }
        if let Some(text) = self.buf.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
            self.buf.insert("");
            self.changed(cx);
        }
    }

    fn paste(&mut self, _: &EditPaste, _: &mut Window, cx: &mut Context<TextInput>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            let line = text.replace(['\r', '\n'], " ");
            self.buf.insert(&line);
            self.changed(cx);
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<TextInput>) {
        cx.emit(InputEvent::Submit);
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<TextInput>) {
        cx.emit(InputEvent::Cancel);
    }

    fn next(&mut self, _: &FocusPage, _: &mut Window, cx: &mut Context<TextInput>) {
        cx.emit(InputEvent::Next);
    }
}

impl EntityInputHandler for TextInput {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        if self.masked {
            return None; // the system never reads a password back
        }
        let range = self.buf.bytes_range_of_utf16(&range_utf16);
        actual_range.replace(self.buf.utf16_range_of_bytes(&range));
        self.buf.text().get(range).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.buf.utf16_range_of_bytes(&self.buf.selected()),
            reversed: self.buf.caret() != self.buf.selected().end,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buf.set_selection_utf16(&range_utf16);
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.buf.len_utf16())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.buf.marked().map(|r| self.buf.utf16_range_of_bytes(&r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.buf.unmark();
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buf.replace_utf16(range_utf16.as_ref(), new_text);
        self.changed(cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.buf.replace_and_mark_utf16(
            range_utf16.as_ref(),
            new_text,
            new_selected_range_utf16.as_ref(),
        );
        cx.notify();
    }

    fn bounds_for_range(
        &mut self,
        range_utf16: Range<usize>,
        bounds: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        let layout = self.layout.as_ref()?;
        let range = self.buf.bytes_range_of_utf16(&range_utf16);
        let (start, end) = (self.shown_index(range.start), self.shown_index(range.end));
        Some(Bounds::from_corners(
            point(bounds.left() + layout.x_for_index(start), bounds.top()),
            point(bounds.left() + layout.x_for_index(end), bounds.bottom()),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        if self.masked {
            return None;
        }
        let local = self.bounds?.localize(&at)?;
        let layout = self.layout.as_ref()?;
        // An index into the window that the line shows is an offset of the text.
        let shown = layout.closest_index_for_x(local.x);
        let bytes = self.windowed.as_ref().map_or(shown, |w| w.to_buffer(shown));
        Some(self.buf.utf16_at_bytes(bytes))
    }
}

impl Render for TextInput {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let focused = self.focus.is_focused(window);
        div()
            .key_context(INPUT_CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(guarded(Self::backspace)))
            .on_action(cx.listener(guarded(Self::delete)))
            .on_action(cx.listener(guarded(Self::left)))
            .on_action(cx.listener(guarded(Self::right)))
            .on_action(cx.listener(guarded(Self::home)))
            .on_action(cx.listener(guarded(Self::end_of_line)))
            .on_action(cx.listener(guarded(Self::select_all)))
            .on_action(cx.listener(guarded(Self::copy)))
            .on_action(cx.listener(guarded(Self::cut)))
            .on_action(cx.listener(guarded(Self::paste)))
            .on_action(cx.listener(guarded(Self::submit)))
            .on_action(cx.listener(guarded(Self::cancel)))
            .on_action(cx.listener(guarded(Self::next)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(guarded(
                    |this: &mut TextInput,
                     _: &MouseDownEvent,
                     window: &mut Window,
                     cx: &mut Context<TextInput>| window.focus(&this.focus, cx),
                )),
            )
            .flex()
            .items_center()
            .when(self.large, |d| {
                d.flex_1().min_w_0().h(px(28.)).text_size(px(17.))
            })
            .when(!self.large, |d| {
                d.w(self.width)
                    .h(px(24.))
                    .px(px(8.))
                    .rounded(px(5.))
                    .bg(theme.field)
                    .border_1()
                    .border_color(if focused { theme.accent } else { theme.rule })
                    .text_size(px(12.))
            })
            .child(InputLine {
                input: cx.entity(),
                theme,
            })
    }
}

/// The input's line, caret and selection; it registers the platform input handler.
struct InputLine {
    input: Entity<TextInput>,
    theme: Theme,
}

struct Prepainted {
    line: Option<ShapedLine>,
    caret: Option<PaintQuad>,
    selection: Option<PaintQuad>,
    /// The window of the text the line shows, for the input to keep (`TextInput::windowed`).
    window: Option<Windowed>,
}

impl IntoElement for InputLine {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

impl Element for InputLine {
    type RequestLayoutState = ();
    type PrepaintState = Prepainted;

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static core::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        let mut style = Style::default();
        style.size.width = relative(1.).into();
        style.size.height = window.line_height().into();
        (window.request_layout(style, [], cx), ())
    }

    fn prepaint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) -> Prepainted {
        let input = self.input.read(cx);
        let focused = input.focus.is_focused(window);
        let style = window.text_style();
        let (shown, cut) = shown_line(&input.buf, input.masked);
        let (text, color) = if shown.is_empty() {
            (input.placeholder.to_owned(), self.theme.ink_dim)
        } else {
            (shown, self.theme.ink)
        };
        let run = TextRun {
            len: text.len(),
            font: style.font(),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line =
            window
                .text_system()
                .shape_line(SharedString::from(text), font_size, &[run], None);
        let typed = !input.buf.text().is_empty();
        let selected = input.buf.selected();
        let x_of = |at: usize| {
            line.x_for_index(shown_index_of(&input.buf, input.masked, cut.as_ref(), at))
        };
        let (caret, selection) = if !focused {
            (None, None)
        } else if selected.is_empty() || !typed {
            let x = if typed {
                x_of(input.buf.caret())
            } else {
                px(0.)
            };
            let caret = fill(
                Bounds::new(
                    point(bounds.left() + x, bounds.top()),
                    size(px(1.5), bounds.bottom() - bounds.top()),
                ),
                self.theme.accent,
            );
            (Some(caret), None)
        } else {
            let selection = fill(
                Bounds::from_corners(
                    point(bounds.left() + x_of(selected.start), bounds.top()),
                    point(bounds.left() + x_of(selected.end), bounds.bottom()),
                ),
                self.theme.selection,
            );
            (None, Some(selection))
        };
        Prepainted {
            line: Some(line),
            caret,
            selection,
            window: cut,
        }
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepainted: &mut Prepainted,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.input.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.input.clone()),
            cx,
        );
        if let Some(selection) = prepainted.selection.take() {
            window.paint_quad(selection);
        }
        let Some(line) = prepainted.line.take() else {
            return;
        };
        if let Err(e) = line.paint(
            bounds.origin,
            window.line_height(),
            TextAlign::Left,
            None,
            window,
            cx,
        ) {
            log(&format!("a dialog input's text: {e}"));
        }
        if let Some(caret) = prepainted.caret.take() {
            window.paint_quad(caret);
        }
        let window = prepainted.window.take();
        self.input.update(cx, |input, _| {
            input.layout = Some(line);
            input.bounds = Some(bounds);
            input.windowed = window;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_dot_is_drawn_for_each_character() {
        assert_eq!(DOT.len_utf8(), 3);
        let shown: String = "pä55".chars().map(|_| DOT).collect();
        assert_eq!(shown.chars().count(), 4);
        // The masked line is those dots, with no window, and the offsets are in dots.
        let mut buf = FieldText::default();
        buf.insert("pä55");
        let (line, cut) = shown_line(&buf, true);
        assert_eq!((line, cut.is_none()), (shown, true));
        assert_eq!(shown_index_of(&buf, true, None, 3), 2 * DOT.len_utf8());
    }

    /// P6 review theme M3: the line of an input that is not masked is a window of at most
    /// `EDIT_WINDOW_CHARS` characters, whatever the text: a 2 MiB paste into the new-tab page's
    /// search box is not shaped whole on every frame. The text is not cut, the caret and the
    /// selection are placed through the window, and a short text is shown whole.
    /// (Mutation: `shown_line` returning the whole text: the line is 2 MiB.)
    #[test]
    fn a_two_mebibyte_paste_is_drawn_through_a_window_and_a_short_text_whole() {
        let mut buf = FieldText::default();
        buf.insert(&"x".repeat(2 << 20));
        let (line, cut) = shown_line(&buf, false);
        let cut = cut.expect("an input that is not masked has a window");
        assert!(
            line.chars().count() <= EDIT_WINDOW_CHARS + 1,
            "{} characters shaped",
            line.chars().count()
        );
        // The caret is at the end of the paste: the window is the end, cut on its start side.
        assert!(cut.start_cut && !cut.end_cut);
        assert!(line.starts_with('\u{2026}'));
        let caret = shown_index_of(&buf, false, Some(&cut), buf.caret());
        assert_eq!(caret, line.len(), "the caret is at the end of the line");
        // A point in the line is a place in the text, near the end of it.
        assert!(cut.to_buffer(caret) <= buf.text().len());
        assert!(cut.to_buffer(caret) >= buf.text().len() - EDIT_WINDOW_CHARS);
        // The text is whole: only the line is windowed.
        assert_eq!(buf.text().len(), 2 << 20);
        // Everything selected (⌘A): the window is the head, as the address field's is.
        buf.select_all();
        let (head, cut) = shown_line(&buf, false);
        assert!(head.chars().count() <= EDIT_WINDOW_CHARS + 1);
        assert!(cut.is_some_and(|c| !c.start_cut && c.end_cut));
        // A short text is shown whole, with no ellipsis, and the offsets are the text's.
        let mut short = FieldText::default();
        short.insert("rust lifetimes");
        let (line, cut) = shown_line(&short, false);
        assert_eq!(line, "rust lifetimes");
        assert_eq!(shown_index_of(&short, false, cut.as_ref(), 4), 4);
    }
}
