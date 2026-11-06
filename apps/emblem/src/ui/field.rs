//! The address field: a single-line text input (the pinned GPUI has no ready-made one).
//!
//! It holds only what is being typed. It never runs a command: it tells the window what happened
//! (`FieldEvent`), and the window runs `field.suggest` on each edit and `field.submit` on Enter.
//! While it is not being edited it shows the selected tab's address.
//!
//! Keys (bound in the `EmblemField` context only, so they never fire for a focused page): text
//! through the platform input handler (so dead keys and IME work), Backspace, Delete, Left,
//! Right, Home/End and ⌘←/⌘→, ⌘A, ⌘X/⌘C/⌘V, Enter, Escape, Up and Down (the suggestions), and Tab
//! (back to the page).

use std::ops::Range;

use gpui::{
    Action, App, Bounds, ClipboardItem, Context, CursorStyle, ElementId, ElementInputHandler,
    Entity, EntityInputHandler, EventEmitter, FocusHandle, GlobalElementId, LayoutId, MouseButton,
    PaintQuad, Pixels, ShapedLine, SharedString, Style, TextAlign, TextRun, UTF16Selection,
    UnderlineStyle, Window, actions, div, fill, point, prelude::*, px, relative, size,
};

use crate::app::{Browser, EditCopy, EditCut, EditPaste, EditSelectAll, FIELD_CONTEXT};
use crate::ui::theme::Theme;
use crate::wiring::log;

actions!(
    emblem_field,
    [
        Backspace, Delete, Left, Right, Home, End, Submit, Cancel, Up, Down, FocusPage
    ]
);

/// The field's own keys, bound in its context (`FIELD_CONTEXT`).
pub fn bindings() -> Vec<(&'static str, Box<dyn Action>)> {
    vec![
        ("backspace", Box::new(Backspace)),
        ("delete", Box::new(Delete)),
        ("left", Box::new(Left)),
        ("right", Box::new(Right)),
        ("home", Box::new(Home)),
        ("end", Box::new(End)),
        ("cmd-left", Box::new(Home)),
        ("cmd-right", Box::new(End)),
        ("enter", Box::new(Submit)),
        ("escape", Box::new(Cancel)),
        ("up", Box::new(Up)),
        ("down", Box::new(Down)),
        ("tab", Box::new(FocusPage)),
    ]
}

/// What happened in the field, for the window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldEvent {
    /// The text changed (`field.suggest`).
    Edited(String),
    /// Enter, with what was typed (`field.submit`).
    Submit(String),
    /// Escape: put the address back and give the page the keyboard.
    Cancel,
    /// Tab: give the page the keyboard.
    FocusPage,
    /// A suggestion up or down.
    Up,
    Down,
    /// A click took the keyboard.
    Clicked,
}

pub struct Field {
    focus: FocusHandle,
    browser: Entity<Browser>,
    /// What is typed, while `editing`.
    text: String,
    /// The selection, in bytes of `text` (always on char boundaries); empty is the caret.
    selected: Range<usize>,
    reversed: bool,
    /// The text an input method is composing.
    marked: Option<Range<usize>>,
    editing: bool,
    layout: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
}

impl EventEmitter<FieldEvent> for Field {}

impl Field {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<Field>) -> Field {
        Field {
            focus: cx.focus_handle(),
            browser,
            text: String::new(),
            selected: 0..0,
            reversed: false,
            marked: None,
            editing: false,
            layout: None,
            bounds: None,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    /// Starts editing with `text`, all of it selected (⌘L, a click).
    pub fn begin(&mut self, text: String, cx: &mut Context<Field>) {
        self.selected = 0..text.len();
        self.text = text;
        self.reversed = false;
        self.marked = None;
        self.editing = true;
        cx.notify();
    }

    /// Stops editing: the field shows the selected tab's address again.
    pub fn end(&mut self, cx: &mut Context<Field>) {
        self.editing = false;
        self.text.clear();
        self.selected = 0..0;
        self.marked = None;
        cx.notify();
    }

    /// The selected tab's address, as the field shows it (and starts editing from).
    pub fn address(&self, cx: &App) -> String {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .and_then(|t| t.url.as_ref())
            .map(|u| u.display_without_credentials())
            .unwrap_or_default()
    }

    fn caret(&self) -> usize {
        if self.reversed {
            self.selected.start
        } else {
            self.selected.end
        }
    }

    fn move_to(&mut self, at: usize, cx: &mut Context<Field>) {
        self.selected = at..at;
        self.reversed = false;
        cx.notify();
    }

    fn before(&self, at: usize) -> usize {
        self.text
            .get(..at)
            .and_then(|s| s.char_indices().next_back())
            .map_or(0, |(i, _)| i)
    }

    fn after(&self, at: usize) -> usize {
        self.text
            .get(at..)
            .and_then(|s| s.chars().next())
            .map_or(self.text.len(), |c| at + c.len_utf8())
    }

    /// Replaces `range` (bytes) with `new`, leaves the caret after it, and says so.
    fn replace(&mut self, range: Range<usize>, new: &str, cx: &mut Context<Field>) {
        let (Some(head), Some(tail)) = (self.text.get(..range.start), self.text.get(range.end..))
        else {
            return;
        };
        self.text = format!("{head}{new}{tail}");
        let at = range.start + new.len();
        self.selected = at..at;
        self.reversed = false;
        self.marked = None;
        self.editing = true;
        cx.emit(FieldEvent::Edited(self.text.clone()));
        cx.notify();
    }

    fn selected_text(&self) -> Option<&str> {
        self.text
            .get(self.selected.clone())
            .filter(|s| !s.is_empty())
    }

    // ---- actions --------------------------------------------------------------------------

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Field>) {
        let range = if self.selected.is_empty() {
            self.before(self.caret())..self.caret()
        } else {
            self.selected.clone()
        };
        if !range.is_empty() {
            self.replace(range, "", cx);
        }
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Field>) {
        let range = if self.selected.is_empty() {
            self.caret()..self.after(self.caret())
        } else {
            self.selected.clone()
        };
        if !range.is_empty() {
            self.replace(range, "", cx);
        }
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Field>) {
        let at = if self.selected.is_empty() {
            self.before(self.caret())
        } else {
            self.selected.start
        };
        self.move_to(at, cx);
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Field>) {
        let at = if self.selected.is_empty() {
            self.after(self.caret())
        } else {
            self.selected.end
        };
        self.move_to(at, cx);
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Field>) {
        self.move_to(0, cx);
    }

    fn end_of_line(&mut self, _: &End, _: &mut Window, cx: &mut Context<Field>) {
        self.move_to(self.text.len(), cx);
    }

    fn select_all(&mut self, _: &EditSelectAll, _: &mut Window, cx: &mut Context<Field>) {
        self.selected = 0..self.text.len();
        self.reversed = false;
        cx.notify();
    }

    fn copy(&mut self, _: &EditCopy, _: &mut Window, cx: &mut Context<Field>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        }
    }

    fn cut(&mut self, _: &EditCut, _: &mut Window, cx: &mut Context<Field>) {
        if let Some(text) = self.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
            self.replace(self.selected.clone(), "", cx);
        }
    }

    fn paste(&mut self, _: &EditPaste, _: &mut Window, cx: &mut Context<Field>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            // One line: a pasted line break becomes a space.
            let line = text.replace(['\r', '\n'], " ");
            self.replace(self.selected.clone(), &line, cx);
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Field>) {
        cx.emit(FieldEvent::Submit(self.text.clone()));
    }

    fn cancel(&mut self, _: &Cancel, _: &mut Window, cx: &mut Context<Field>) {
        cx.emit(FieldEvent::Cancel);
    }

    fn up(&mut self, _: &Up, _: &mut Window, cx: &mut Context<Field>) {
        cx.emit(FieldEvent::Up);
    }

    fn down(&mut self, _: &Down, _: &mut Window, cx: &mut Context<Field>) {
        cx.emit(FieldEvent::Down);
    }

    fn focus_page(&mut self, _: &FocusPage, _: &mut Window, cx: &mut Context<Field>) {
        cx.emit(FieldEvent::FocusPage);
    }

    // ---- UTF-16 (the platform's input offsets) ---------------------------------------------

    fn bytes_at_utf16(&self, offset: usize) -> usize {
        let mut bytes = 0;
        let mut units = 0;
        for c in self.text.chars() {
            if units >= offset {
                break;
            }
            units += c.len_utf16();
            bytes += c.len_utf8();
        }
        bytes
    }

    fn utf16_at_bytes(&self, offset: usize) -> usize {
        let mut bytes = 0;
        let mut units = 0;
        for c in self.text.chars() {
            if bytes >= offset {
                break;
            }
            bytes += c.len_utf8();
            units += c.len_utf16();
        }
        units
    }

    fn bytes_range_of_utf16(&self, r: &Range<usize>) -> Range<usize> {
        self.bytes_at_utf16(r.start)..self.bytes_at_utf16(r.end)
    }

    fn utf16_range_of_bytes(&self, r: &Range<usize>) -> Range<usize> {
        self.utf16_at_bytes(r.start)..self.utf16_at_bytes(r.end)
    }
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        let range = self.bytes_range_of_utf16(&range_utf16);
        actual_range.replace(self.utf16_range_of_bytes(&range));
        self.text.get(range).map(str::to_owned)
    }

    fn selected_text_range(
        &mut self,
        _ignore_disabled_input: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        Some(UTF16Selection {
            range: self.utf16_range_of_bytes(&self.selected),
            reversed: self.reversed,
        })
    }

    fn set_selected_text_range(
        &mut self,
        range_utf16: Range<usize>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.selected = self.bytes_range_of_utf16(&range_utf16);
        self.reversed = false;
        cx.notify();
    }

    fn text_length_utf16(&mut self, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        Some(self.text.encode_utf16().count())
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.marked.as_ref().map(|r| self.utf16_range_of_bytes(r))
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        self.marked = None;
        cx.notify();
    }

    fn replace_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.bytes_range_of_utf16(r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected.clone());
        self.replace(range, new_text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = range_utf16
            .as_ref()
            .map(|r| self.bytes_range_of_utf16(r))
            .or_else(|| self.marked.clone())
            .unwrap_or_else(|| self.selected.clone());
        let (Some(head), Some(tail)) = (self.text.get(..range.start), self.text.get(range.end..))
        else {
            return;
        };
        self.text = format!("{head}{new_text}{tail}");
        self.marked = (!new_text.is_empty()).then(|| range.start..range.start + new_text.len());
        let start = self.utf16_at_bytes(range.start);
        let len = new_text.encode_utf16().count();
        self.selected = new_selected_range_utf16.map_or_else(
            || {
                let at = range.start + new_text.len();
                at..at
            },
            |s| self.bytes_range_of_utf16(&(start + s.start.min(len)..start + s.end.min(len))),
        );
        self.reversed = false;
        self.editing = true;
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
        let range = self.bytes_range_of_utf16(&range_utf16);
        Some(Bounds::from_corners(
            point(
                bounds.left() + layout.x_for_index(range.start),
                bounds.top(),
            ),
            point(
                bounds.left() + layout.x_for_index(range.end),
                bounds.bottom(),
            ),
        ))
    }

    fn character_index_for_point(
        &mut self,
        at: gpui::Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        let local = self.bounds?.localize(&at)?;
        let layout = self.layout.as_ref()?;
        Some(self.utf16_at_bytes(layout.closest_index_for_x(local.x)))
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let focused = self.focus.is_focused(window);
        div()
            .id("field")
            .key_context(FIELD_CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(Self::backspace))
            .on_action(cx.listener(Self::delete))
            .on_action(cx.listener(Self::left))
            .on_action(cx.listener(Self::right))
            .on_action(cx.listener(Self::home))
            .on_action(cx.listener(Self::end_of_line))
            .on_action(cx.listener(Self::select_all))
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::cut))
            .on_action(cx.listener(Self::paste))
            .on_action(cx.listener(Self::submit))
            .on_action(cx.listener(Self::cancel))
            .on_action(cx.listener(Self::up))
            .on_action(cx.listener(Self::down))
            .on_action(cx.listener(Self::focus_page))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.focus, cx);
                    cx.emit(FieldEvent::Clicked);
                }),
            )
            .flex()
            .items_center()
            .flex_1()
            .h(px(28.))
            .px(px(10.))
            .rounded(px(7.))
            .bg(theme.field)
            .border_1()
            .border_color(if focused { theme.accent } else { theme.rule })
            .text_size(px(13.))
            .child(TextLine {
                field: cx.entity(),
                theme,
            })
    }
}

/// The line of text, with the caret and the selection; it registers the field's input handler.
struct TextLine {
    field: Entity<Field>,
    theme: Theme,
}

struct Prepainted {
    line: Option<ShapedLine>,
    caret: Option<PaintQuad>,
    selection: Option<PaintQuad>,
}

impl IntoElement for TextLine {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

const PLACEHOLDER: &str = "Search or enter an address";

impl Element for TextLine {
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
        let field = self.field.read(cx);
        let focused = field.focus.is_focused(window);
        let style = window.text_style();
        let (shown, color) = if field.editing {
            (field.text.clone(), self.theme.ink)
        } else {
            let address = field.address(cx);
            if address.is_empty() {
                (PLACEHOLDER.to_owned(), self.theme.ink_dim)
            } else {
                (address, self.theme.ink)
            }
        };
        let base = TextRun {
            len: shown.len(),
            font: style.font(),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let runs = match field.marked.as_ref().filter(|_| field.editing) {
            Some(marked) => [
                TextRun {
                    len: marked.start,
                    ..base.clone()
                },
                TextRun {
                    len: marked.end.saturating_sub(marked.start),
                    underline: Some(UnderlineStyle {
                        color: Some(color.into()),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..base.clone()
                },
                TextRun {
                    len: shown.len().saturating_sub(marked.end),
                    ..base
                },
            ]
            .into_iter()
            .filter(|r| r.len > 0)
            .collect(),
            None => vec![base],
        };
        let font_size = style.font_size.to_pixels(window.rem_size());
        let line =
            window
                .text_system()
                .shape_line(SharedString::from(shown), font_size, &runs, None);
        let (caret, selection) = if !(field.editing && focused) {
            (None, None)
        } else if field.selected.is_empty() {
            let x = line.x_for_index(field.caret());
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
                    point(
                        bounds.left() + line.x_for_index(field.selected.start),
                        bounds.top(),
                    ),
                    point(
                        bounds.left() + line.x_for_index(field.selected.end),
                        bounds.bottom(),
                    ),
                ),
                self.theme.selection,
            );
            (None, Some(selection))
        };
        Prepainted {
            line: Some(line),
            caret,
            selection,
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
        let focus = self.field.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.field.clone()),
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
            log(&format!("the field's text: {e}"));
        }
        if let Some(caret) = prepainted.caret.take() {
            window.paint_quad(caret);
        }
        self.field.update(cx, |field, _| {
            field.layout = Some(line);
            field.bounds = Some(bounds);
        });
    }
}
