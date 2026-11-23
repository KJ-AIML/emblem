//! The address field: a single-line text input (the pinned GPUI has no ready-made one).
//!
//! It holds only what is being typed. It never runs a command: it tells the window what happened
//! (`FieldEvent`), and the window runs `field.suggest` on each edit and `field.submit` on Enter.
//! While it is not being edited it shows the selected tab's address.
//!
//! Keys (bound in the `EmblemField` context only, so they never fire for a focused page): text
//! through the platform input handler (so dead keys and IME work), Backspace, Delete, Left,
//! Right, Home/End and ⌘←/⌘→, ⌥←/⌥→ (a word), each of those with ⇧ to select, ⌘A, ⌘X/⌘C/⌘V,
//! Enter, Escape, Up and Down (the suggestions), and Tab (back to the page). The caret steps by
//! grapheme cluster (`FieldText`). While the field is being edited and is empty, the placeholder
//! stays, dimmed, behind the caret.
//!
//! **Two looks** (`FieldStyle`). `Bar` is the field of the Top mode's toolbar, as it was. `Pill` is
//! the address pill of the Left mode's toolbar (P6): while it is not being edited it shows a lock
//! (a globe for a page that is not https) and the host, centred (`idle_label`; a blank tab shows
//! the placeholder); a click, ⌘L and ⌘T take it into editing, which shows the whole address with
//! a search icon before it, left-aligned, as the bar does.
//!
//! The line shapes and draws what it shows, every frame, so it never shapes a long buffer whole:
//! when the field is not being edited it shows at most `MAX_SHOWN_CHARS` of the address, and while
//! it is being edited, a buffer over `EDIT_WINDOW_CHARS` (⌘L on an address of up to 2 MiB, a large
//! paste) is drawn through a window of that many characters around the caret (or from the start,
//! when the whole buffer is selected, as ⌘L leaves it: the head is what the field shows when it is
//! not being edited), with "…" on a cut side (`field_text::window_around`); the caret, the selection, the composing text and the mouse
//! are placed through the window's offset (`Windowed`). The buffer itself is never cut: editing,
//! copy and submit use all of it.

use std::ops::Range;

use gpui::{
    Action, AnyElement, App, Bounds, ClipboardItem, Context, CursorStyle, ElementId,
    ElementInputHandler, Entity, EntityInputHandler, EventEmitter, FocusHandle, GlobalElementId,
    Hsla, LayoutId, MouseButton, MouseDownEvent, PaintQuad, Pixels, ShapedLine, SharedString,
    Style, TextAlign, TextRun, UTF16Selection, UnderlineStyle, Window, actions, div, fill, point,
    prelude::*, px, relative, size,
};

use crate::app::{Browser, EditCopy, EditCut, EditPaste, EditSelectAll, FIELD_CONTEXT};
use crate::ui::field_text::{EDIT_WINDOW_CHARS, FieldText, Windowed, clip_display, window_around};
use crate::ui::guarded;
use crate::ui::icons::{Icon, icon};
use crate::ui::theme::Theme;
use crate::wiring::log;

actions!(
    emblem_field,
    [
        Backspace,
        Delete,
        Left,
        Right,
        Home,
        End,
        WordLeft,
        WordRight,
        SelectLeft,
        SelectRight,
        SelectHome,
        SelectEnd,
        SelectWordLeft,
        SelectWordRight,
        Submit,
        Cancel,
        Up,
        Down,
        FocusPage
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
        ("alt-left", Box::new(WordLeft)),
        ("alt-right", Box::new(WordRight)),
        ("shift-left", Box::new(SelectLeft)),
        ("shift-right", Box::new(SelectRight)),
        ("shift-home", Box::new(SelectHome)),
        ("shift-end", Box::new(SelectEnd)),
        ("cmd-shift-left", Box::new(SelectHome)),
        ("cmd-shift-right", Box::new(SelectEnd)),
        ("alt-shift-left", Box::new(SelectWordLeft)),
        ("alt-shift-right", Box::new(SelectWordRight)),
        ("enter", Box::new(Submit)),
        ("escape", Box::new(Cancel)),
        ("up", Box::new(Up)),
        ("down", Box::new(Down)),
        ("tab", Box::new(FocusPage)),
    ]
}

/// What the address field is for (P3e): typing an address (`Address`, as always), searching the
/// open tabs (`SearchTabs`, ⌘K: only `OpenTab` rows, the first preselected) or renaming a tab
/// (`Rename`: the text is the tab's label, all selected, no suggestions).
#[allow(dead_code, reason = "P3e skeleton: B removes this")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldMode {
    Address,
    SearchTabs,
    Rename(emblem_primitives::TabId),
}

/// Puts the field in `mode` and gives it the keyboard (Search Tabs…, Rename Tab…). A tab switch
/// ends a rename (the P6 `browser_changed` rule).
///
/// Stream B of P3e builds this; the skeleton does nothing.
pub fn begin_mode(field: &Entity<Field>, mode: FieldMode, window: &mut Window, cx: &mut App) {
    let _ = (field, mode, window, cx);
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

/// How the field looks (see the module docs).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum FieldStyle {
    /// The field of the Top mode's toolbar.
    #[default]
    Bar,
    /// The address pill of the Left mode's toolbar.
    Pill,
}

pub struct Field {
    style: FieldStyle,
    focus: FocusHandle,
    browser: Entity<Browser>,
    /// What is typed and the caret, while `editing` (the maths: `FieldText`).
    buf: FieldText,
    editing: bool,
    layout: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    /// The window of the buffer that `layout` was shaped from, while the buffer is over
    /// `EDIT_WINDOW_CHARS` (or has been drawn whole: then the offsets map to themselves).
    windowed: Option<Windowed>,
}

impl EventEmitter<FieldEvent> for Field {}

impl Field {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<Field>) -> Field {
        Field {
            style: FieldStyle::Bar,
            focus: cx.focus_handle(),
            browser,
            buf: FieldText::default(),
            editing: false,
            layout: None,
            bounds: None,
            windowed: None,
        }
    }

    pub fn focus_handle(&self) -> &FocusHandle {
        &self.focus
    }

    /// How the field looks from the next frame (the window says it every frame, so the setting can
    /// change between the two modes while the app runs); redraws only when it changed.
    pub fn set_style(&mut self, style: FieldStyle, cx: &mut Context<Field>) {
        if self.style != style {
            self.style = style;
            cx.notify();
        }
    }

    pub fn is_editing(&self) -> bool {
        self.editing
    }

    /// Starts editing with `text`, all of it selected (⌘L, a click).
    pub fn begin(&mut self, text: String, cx: &mut Context<Field>) {
        self.buf = FieldText::with_all_selected(text);
        self.editing = true;
        cx.notify();
    }

    /// Stops editing: the field shows the selected tab's address again.
    pub fn end(&mut self, cx: &mut Context<Field>) {
        self.editing = false;
        self.buf = FieldText::default();
        cx.notify();
    }

    /// The selected tab's address, all of it, without credentials: what editing starts from and
    /// what a copy gives.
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

    /// The selected tab's address as the line shows it when the field is not being edited: at most
    /// `MAX_SHOWN_CHARS` characters (`shown_address_of`), drawn every frame.
    fn shown_address(&self, cx: &App) -> String {
        let browser = self.browser.read(cx);
        shown_address_of(
            browser
                .state()
                .strip
                .selected_tab()
                .and_then(|t| t.url.as_ref()),
        )
    }

    /// After a change to the text: say so (the window asks for suggestions) and redraw.
    fn edited(&mut self, changed: bool, cx: &mut Context<Field>) {
        if changed {
            self.editing = true;
            cx.emit(FieldEvent::Edited(self.buf.text().to_owned()));
        }
        cx.notify();
    }

    // ---- actions --------------------------------------------------------------------------

    fn backspace(&mut self, _: &Backspace, _: &mut Window, cx: &mut Context<Field>) {
        let changed = self.buf.backspace();
        self.edited(changed, cx);
    }

    fn delete(&mut self, _: &Delete, _: &mut Window, cx: &mut Context<Field>) {
        let changed = self.buf.delete();
        self.edited(changed, cx);
    }

    fn left(&mut self, _: &Left, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.left();
        cx.notify();
    }

    fn right(&mut self, _: &Right, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.right();
        cx.notify();
    }

    fn home(&mut self, _: &Home, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.home();
        cx.notify();
    }

    fn end_of_line(&mut self, _: &End, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.end();
        cx.notify();
    }

    fn word_left(&mut self, _: &WordLeft, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.word_left();
        cx.notify();
    }

    fn word_right(&mut self, _: &WordRight, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.word_right();
        cx.notify();
    }

    fn select_left(&mut self, _: &SelectLeft, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.select_left();
        cx.notify();
    }

    fn select_right(&mut self, _: &SelectRight, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.select_right();
        cx.notify();
    }

    fn select_home(&mut self, _: &SelectHome, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.select_home();
        cx.notify();
    }

    fn select_end(&mut self, _: &SelectEnd, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.select_end();
        cx.notify();
    }

    fn select_word_left(&mut self, _: &SelectWordLeft, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.select_word_left();
        cx.notify();
    }

    fn select_word_right(&mut self, _: &SelectWordRight, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.select_word_right();
        cx.notify();
    }

    fn select_all(&mut self, _: &EditSelectAll, _: &mut Window, cx: &mut Context<Field>) {
        self.buf.select_all();
        cx.notify();
    }

    fn copy(&mut self, _: &EditCopy, _: &mut Window, cx: &mut Context<Field>) {
        if let Some(text) = self.buf.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
        }
    }

    fn cut(&mut self, _: &EditCut, _: &mut Window, cx: &mut Context<Field>) {
        if let Some(text) = self.buf.selected_text() {
            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()));
            let changed = self.buf.insert("");
            self.edited(changed, cx);
        }
    }

    fn paste(&mut self, _: &EditPaste, _: &mut Window, cx: &mut Context<Field>) {
        if let Some(text) = cx.read_from_clipboard().and_then(|item| item.text()) {
            // One line: a pasted line break becomes a space.
            let line = text.replace(['\r', '\n'], " ");
            let changed = self.buf.insert(&line);
            self.edited(changed, cx);
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Field>) {
        cx.emit(FieldEvent::Submit(self.buf.text().to_owned()));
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
}

impl EntityInputHandler for Field {
    fn text_for_range(
        &mut self,
        range_utf16: Range<usize>,
        actual_range: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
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
        let changed = self.buf.replace_utf16(range_utf16.as_ref(), new_text);
        self.edited(changed, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range_utf16: Option<Range<usize>>,
        new_text: &str,
        new_selected_range_utf16: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        // Composing text is not a finished edit: no suggestions until it is committed.
        if self.buf.replace_and_mark_utf16(
            range_utf16.as_ref(),
            new_text,
            new_selected_range_utf16.as_ref(),
        ) {
            self.editing = true;
        }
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
        // The line shows a window of a long buffer: the offsets are in the buffer's.
        let shown = |at: usize| self.windowed.as_ref().map_or(at, |w| w.to_shown(at));
        Some(Bounds::from_corners(
            point(
                bounds.left() + layout.x_for_index(shown(range.start)),
                bounds.top(),
            ),
            point(
                bounds.left() + layout.x_for_index(shown(range.end)),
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
        let shown = layout.closest_index_for_x(local.x);
        // An index into the window that the line shows is an offset of the buffer.
        let bytes = self.windowed.as_ref().map_or(shown, |w| w.to_buffer(shown));
        Some(self.buf.utf16_at_bytes(bytes))
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let focused = self.focus.is_focused(window);
        let pill = self.style == FieldStyle::Pill;
        let text = || TextLine {
            field: cx.entity(),
            theme,
        };
        // What is inside the box: the pill at rest shows the host, a pill being edited has a search
        // icon before the line, the bar is the line alone.
        let content: AnyElement = if pill && !self.editing {
            let url = self.browser.read(cx).state().strip.selected_tab();
            idle_content(&idle_label(url.and_then(|t| t.url.as_ref())), theme)
        } else if pill {
            div()
                .flex()
                .flex_1()
                .items_center()
                .gap(px(8.))
                .min_w(px(0.))
                .child(icon(Icon::Search, px(PILL_ICON), theme.ink_dim.into()))
                .child(div().flex_1().min_w(px(0.)).overflow_hidden().child(text()))
                .into_any_element()
        } else {
            text().into_any_element()
        };
        let (height, radius) = if pill {
            (PILL_HEIGHT, PILL_RADIUS)
        } else {
            (28., 7.)
        };
        let (ground, ring): (Hsla, Hsla) = if pill {
            pill_veils(theme)
        } else {
            (theme.field.into(), theme.rule.into())
        };
        div()
            .id("field")
            .key_context(FIELD_CONTEXT)
            .track_focus(&self.focus)
            .cursor(CursorStyle::IBeam)
            .on_action(cx.listener(guarded(Self::backspace)))
            .on_action(cx.listener(guarded(Self::delete)))
            .on_action(cx.listener(guarded(Self::left)))
            .on_action(cx.listener(guarded(Self::right)))
            .on_action(cx.listener(guarded(Self::home)))
            .on_action(cx.listener(guarded(Self::end_of_line)))
            .on_action(cx.listener(guarded(Self::word_left)))
            .on_action(cx.listener(guarded(Self::word_right)))
            .on_action(cx.listener(guarded(Self::select_left)))
            .on_action(cx.listener(guarded(Self::select_right)))
            .on_action(cx.listener(guarded(Self::select_home)))
            .on_action(cx.listener(guarded(Self::select_end)))
            .on_action(cx.listener(guarded(Self::select_word_left)))
            .on_action(cx.listener(guarded(Self::select_word_right)))
            .on_action(cx.listener(guarded(Self::select_all)))
            .on_action(cx.listener(guarded(Self::copy)))
            .on_action(cx.listener(guarded(Self::cut)))
            .on_action(cx.listener(guarded(Self::paste)))
            .on_action(cx.listener(guarded(Self::submit)))
            .on_action(cx.listener(guarded(Self::cancel)))
            .on_action(cx.listener(guarded(Self::up)))
            .on_action(cx.listener(guarded(Self::down)))
            .on_action(cx.listener(guarded(Self::focus_page)))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(guarded(
                    |this: &mut Field,
                     _: &MouseDownEvent,
                     window: &mut Window,
                     cx: &mut Context<Field>| {
                        window.focus(&this.focus, cx);
                        cx.emit(FieldEvent::Clicked);
                    },
                )),
            )
            .flex()
            .items_center()
            .flex_1()
            .h(px(height))
            .px(px(10.))
            .rounded(px(radius))
            .bg(ground)
            .border_1()
            .border_color(if focused { theme.accent.into() } else { ring })
            .text_size(px(13.))
            .child(content)
    }
}

/// The pill's ground and its ring at rest: the ink at a low alpha over the card (dark: 7 % and 14 %,
/// light: 4.5 % and 14 %), so they take the tint of the space's card (`theme.field` and `theme.rule`
/// are neutral greys with a blue cast and look foreign on a maroon card). The Top bar keeps those.
fn pill_veils(theme: Theme) -> (Hsla, Hsla) {
    let ink = Hsla::from(theme.ink);
    let ground = if theme.dark { 0.07 } else { 0.045 };
    (ink.opacity(ground), ink.opacity(0.14))
}

/// The pill's height and corner radius, and its icons' size, in points. The radius is the
/// reference's, about 12 (it was 9): on a 26 point pill that is nearly a capsule. (The sidebar
/// rows' pill, `tab_row::PILL_R`, is another and is not this file's.)
const PILL_HEIGHT: f32 = crate::ui::toolbar::PILL_H;
const PILL_RADIUS: f32 = 12.;
const PILL_ICON: f32 = 14.;

/// The most characters of the host (or of an address that is not a web page's) the pill shows at
/// rest.
const IDLE_MAX_CHARS: usize = 256;

/// What the pill shows while it is not being edited.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdleLabel {
    pub text: String,
    pub icon: Icon,
    /// The placeholder (a blank tab): drawn dimmed.
    pub dim: bool,
    /// The page is not https: its icon is drawn in the warning colour.
    pub warn: bool,
}

/// The pill at rest for the selected tab's address (`None`: a blank tab): the host without
/// credentials and without a leading `www.`, with a lock for https and a globe for http (marked,
/// as the connection is not private); the whole address for what is not a web page (`emblem://`,
/// `about:`, `file:`); the placeholder for no address. The host is the URL's own (an internationalised
/// name is shown in its `xn--` form, so a look-alike cannot pass for another). Only the start of an
/// address is looked at, so one of 20 MiB costs what a short one does.
pub fn idle_label(url: Option<&emblem_primitives::SiteUrl>) -> IdleLabel {
    let Some(url) = url else {
        return IdleLabel {
            text: PLACEHOLDER.to_owned(),
            icon: Icon::Search,
            dim: true,
            warn: false,
        };
    };
    let secure = url.scheme() == "https";
    let web = secure || url.scheme() == "http";
    match url.host_str().filter(|_| web) {
        Some(host) => {
            // `www.` alone is a host too: it is left whole rather than made nothing.
            let host = host
                .strip_prefix("www.")
                .filter(|rest| !rest.is_empty())
                .unwrap_or(host);
            // A port the scheme does not give by itself is part of where the page is.
            let default = if secure { 443 } else { 80 };
            let text = match url.port_or_known_default() {
                Some(port) if port != default => format!("{host}:{port}"),
                _ => host.to_owned(),
            };
            IdleLabel {
                text: clip_display(&text, IDLE_MAX_CHARS).into_owned(),
                icon: if secure { Icon::Lock } else { Icon::Globe },
                dim: false,
                warn: !secure,
            }
        }
        None => IdleLabel {
            text: shown_address_of(Some(url)),
            icon: Icon::Globe,
            dim: false,
            warn: false,
        },
    }
}

/// `label` as the element at the pill's middle.
fn idle_content(label: &IdleLabel, theme: Theme) -> AnyElement {
    let (mark, ink) = if label.warn {
        (theme.warn, theme.ink)
    } else if label.dim {
        (theme.ink_dim, theme.ink_dim)
    } else {
        (theme.ink_dim, theme.ink)
    };
    div()
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .min_w(px(0.))
        .overflow_hidden()
        .child(icon(label.icon, px(PILL_ICON), mark.into()))
        .child(
            div()
                .min_w(px(0.))
                .truncate()
                .text_color(ink)
                .child(label.text.clone()),
        )
        .into_any_element()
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
    window: Option<Windowed>,
}

impl IntoElement for TextLine {
    type Element = Self;

    fn into_element(self) -> Self::Element {
        self
    }
}

const PLACEHOLDER: &str = "Search or enter an address";

/// The most characters of an address the line shows when the field is not being edited. The field
/// is a few hundred points wide; a page can take a tab to an address of 2 MiB, and shaping that
/// text on every frame stalls the window.
const MAX_SHOWN_CHARS: usize = 2_048;

/// An address as the line shows it: without credentials, and cut to `MAX_SHOWN_CHARS` characters
/// with "…" (`clip_display`). The address is not changed.
fn shown_address_of(url: Option<&emblem_primitives::SiteUrl>) -> String {
    let Some(url) = url else {
        return String::new();
    };
    // Credentials are rare: only an address with some is copied whole to take them off.
    let text = if url.has_credentials() {
        std::borrow::Cow::Owned(url.display_without_credentials())
    } else {
        std::borrow::Cow::Borrowed(url.as_str())
    };
    clip_display(&text, MAX_SHOWN_CHARS).into_owned()
}

/// What the field's line shows.
struct Shown {
    /// The text to shape: while editing, the buffer, or a window of it when it is over
    /// `EDIT_WINDOW_CHARS` (B10: the line shapes what it draws, not a 20 MiB paste every frame).
    text: String,
    /// It is the dimmed placeholder.
    dim: bool,
    /// The window of the buffer that `text` is, when the line is drawing the buffer: the caret, the
    /// selection and the composing text are placed through it.
    window: Option<Windowed>,
}

/// What the field's line shows: the text being edited (through a window when it is long); while
/// editing an empty field, the placeholder (it stays while the field is focused and empty, behind
/// the caret); when not editing, the address, or the placeholder if there is none.
fn shown_text(editing: bool, buf: &FieldText, address: impl FnOnce() -> String) -> Shown {
    let placeholder = || Shown {
        text: PLACEHOLDER.to_owned(),
        dim: true,
        window: None,
    };
    if editing {
        if buf.text().is_empty() {
            placeholder()
        } else {
            let window = window_around(buf.text(), buf.caret(), buf.selected(), EDIT_WINDOW_CHARS);
            Shown {
                text: window.shown(buf.text()),
                dim: false,
                window: Some(window),
            }
        }
    } else {
        let address = address();
        if address.is_empty() {
            placeholder()
        } else {
            Shown {
                text: address,
                dim: false,
                window: None,
            }
        }
    }
}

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
        let Shown {
            text: shown,
            dim,
            window: cut,
        } = shown_text(field.editing, &field.buf, || field.shown_address(cx));
        // A byte offset of the buffer as an index into what is shaped.
        let place = |at: usize| cut.as_ref().map_or(at, |w| w.to_shown(at));
        let color = if dim {
            self.theme.ink_dim
        } else {
            self.theme.ink
        };
        let base = TextRun {
            len: shown.len(),
            font: style.font(),
            color: color.into(),
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let selected = field.buf.selected();
        let runs = match field.buf.marked().filter(|_| field.editing) {
            Some(marked) => [
                TextRun {
                    len: place(marked.start),
                    ..base.clone()
                },
                TextRun {
                    len: place(marked.end).saturating_sub(place(marked.start)),
                    underline: Some(UnderlineStyle {
                        color: Some(color.into()),
                        thickness: px(1.),
                        wavy: false,
                    }),
                    ..base.clone()
                },
                TextRun {
                    len: shown.len().saturating_sub(place(marked.end)),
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
        } else if selected.is_empty() {
            let x = line.x_for_index(place(field.buf.caret()));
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
                        bounds.left() + line.x_for_index(place(selected.start)),
                        bounds.top(),
                    ),
                    point(
                        bounds.left() + line.x_for_index(place(selected.end)),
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
        let window = prepainted.window.take();
        self.field.update(cx, |field, _| {
            field.layout = Some(line);
            field.bounds = Some(bounds);
            field.windowed = window;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P6 (integration): the pill's ground and ring are veils of the ink laid over the card, so a
    /// maroon card has a warm pill and a teal one a cool pill (`theme.field` is a bluish grey that
    /// shows on a tinted card as a stranger), and the text stays readable on it over every accent
    /// in both appearances: the ink at 4.5 : 1, the placeholder (`ink_dim`) at 3 : 1.
    #[test]
    fn the_pill_is_a_veil_that_follows_the_cards_tint_and_stays_readable() {
        fn over(veil: gpui::Hsla, base: gpui::Hsla) -> gpui::Rgba {
            let (v, b) = (gpui::Rgba::from(veil), gpui::Rgba::from(base));
            let mix = |top: f32, under: f32| top * v.a + under * (1. - v.a);
            gpui::Rgba {
                r: mix(v.r, b.r),
                g: mix(v.g, b.g),
                b: mix(v.b, b.b),
                a: 1.,
            }
        }
        fn luminance(c: gpui::Rgba) -> f32 {
            let linear = |c: f32| {
                if c <= 0.040_45 {
                    c / 12.92
                } else {
                    ((c + 0.055) / 1.055).powf(2.4)
                }
            };
            0.2126 * linear(c.r) + 0.7152 * linear(c.g) + 0.0722 * linear(c.b)
        }
        let contrast = |a: gpui::Rgba, b: gpui::Rgba| {
            let (a, b) = (luminance(a), luminance(b));
            (a.max(b) + 0.05) / (a.min(b) + 0.05)
        };
        for dark in [false, true] {
            let theme = Theme::new(dark);
            let (ground, ring) = pill_veils(theme);
            assert!(
                ground.a > 0. && ground.a < 0.2 && ring.a > 0. && ring.a < 0.3,
                "dark {dark}: veils, not solid greys ({ground:?}, {ring:?})"
            );
            for accent in 0..8 {
                let card = crate::ui::theme::frame_colours(accent, dark).card;
                let seen = over(ground, card);
                assert_ne!(seen, gpui::Rgba::from(card), "the pill shows on the card");
                let ink = contrast(theme.ink, seen);
                let dim = contrast(theme.ink_dim, seen);
                assert!(ink >= 4.5, "accent {accent} dark {dark}: ink {ink:.2}:1");
                assert!(dim >= 3., "accent {accent} dark {dark}: dim {dim:.2}:1");
            }
        }
        // The pill is drawn from the veils (the Top bar from the neutral pair).
        let source = include_str!("field.rs");
        let render = &source[source.find("impl Render for Field").unwrap()..];
        let render = &render[..render.find("/// The pill's ground and its ring").unwrap()];
        assert!(render.contains("pill_veils(theme)"), "{render}");
        assert!(render.contains(".bg(ground)"), "{render}");
    }

    /// P6 tuning: the pill's corners are 12 points, as the reference's (about 12 where ours were
    /// 9), and the pill is drawn with that constant; a radius over half its height would be a
    /// different shape. (Mutation: `PILL_RADIUS` back to 9.)
    #[test]
    fn the_pill_has_the_references_12_point_corners() {
        assert_eq!(PILL_RADIUS, 12.);
        const { assert!(PILL_RADIUS * 2. <= PILL_HEIGHT) }
        let source = include_str!("field.rs");
        let render = &source[source.find("impl Render for Field").unwrap()..];
        assert!(render.contains("(PILL_HEIGHT, PILL_RADIUS)"), "{render}");
    }

    /// F-3: the field shows at most 2,048 characters of an address, whatever the tab is on, and
    /// the address itself is not changed.
    #[test]
    fn the_address_shown_is_clipped_and_the_address_is_not() {
        use emblem_primitives::SiteUrl;
        assert_eq!(shown_address_of(None), "");
        let small = SiteUrl::parse("https://u:pw@a.example/x?y=1").unwrap();
        assert_eq!(shown_address_of(Some(&small)), "https://a.example/x?y=1");
        // 2 MiB, the most the web engine lets a page commit, with and without credentials.
        for head in ["https://a.example/?", "https://u:pw@a.example/?"] {
            let long = SiteUrl::parse(&format!("{head}{}", "q".repeat(2 << 20))).unwrap();
            let shown = shown_address_of(Some(&long));
            assert_eq!(shown.chars().count(), MAX_SHOWN_CHARS + 1, "{head}");
            assert!(shown.starts_with("https://a.example/?qqq"), "{head}");
            assert!(shown.ends_with("q…"), "{head}");
            // What starts an edit and what a copy gives is still the whole address.
            assert!(long.display_without_credentials().len() > 2 << 20);
        }
    }

    /// Task 17: the placeholder stays while the field is focused, being edited and empty.
    #[test]
    fn the_placeholder_stays_while_editing_an_empty_field() {
        let none = String::new;
        let empty = FieldText::default();
        let typed = FieldText::with_all_selected("ab".to_owned());
        let placeholder = |s: Shown| (s.text, s.dim);
        assert_eq!(
            placeholder(shown_text(true, &empty, none)),
            (PLACEHOLDER.to_owned(), true)
        );
        assert_eq!(
            placeholder(shown_text(true, &empty, || "https://a.example/".to_owned())),
            (PLACEHOLDER.to_owned(), true),
            "the address is not shown while editing"
        );
        assert_eq!(
            placeholder(shown_text(true, &typed, none)),
            ("ab".to_owned(), false)
        );
        assert_eq!(
            placeholder(shown_text(false, &empty, none)),
            (PLACEHOLDER.to_owned(), true)
        );
        assert_eq!(
            placeholder(shown_text(false, &empty, || "https://a.example/".to_owned())),
            ("https://a.example/".to_owned(), false)
        );
    }

    /// B10: while editing, what the line shapes is a window of at most `EDIT_WINDOW_CHARS` (and
    /// two ellipses) however long the buffer is; the buffer itself, what a copy and Enter use, is
    /// the whole text.
    #[test]
    fn the_line_shapes_a_window_of_a_long_buffer_and_the_buffer_is_whole() {
        let mut buf = FieldText::with_all_selected("x".repeat(20 << 20));
        buf.home();
        for caret_at in ["start", "end"] {
            if caret_at == "end" {
                buf.end();
            }
            let shown = shown_text(true, &buf, String::new);
            let chars = shown.text.chars().count();
            assert!(
                chars <= EDIT_WINDOW_CHARS + 2,
                "{caret_at}: {chars} characters"
            );
            assert!(!shown.dim);
            let window = shown.window.as_ref().expect("a window");
            assert!(window.range.start <= buf.caret() && buf.caret() <= window.range.end);
        }
        // The whole buffer is still there for the edit, the copy and the submit.
        assert_eq!(buf.text().len(), 20 << 20);
        buf.select_all();
        assert_eq!(buf.selected_text().map(str::len), Some(20 << 20));
        // A short buffer is shaped whole, with no ellipsis.
        let short = FieldText::with_all_selected("https://a.example/".to_owned());
        let shown = shown_text(true, &short, String::new);
        assert_eq!(shown.text, "https://a.example/");
        assert!(shown.window.is_some_and(|w| !w.start_cut && !w.end_cut));
    }

    /// R-8: ⌘L on a long address (`begin` selects all) shows the start of it, with "…" after, as the
    /// field shows the address when it is not being edited.
    #[test]
    fn a_long_address_that_starts_an_edit_shows_its_start() {
        let address = format!("https://a.example/?{}", "q".repeat(2 << 20));
        let buf = FieldText::with_all_selected(address);
        let shown = shown_text(true, &buf, String::new);
        assert!(
            shown.text.starts_with("https://a.example/?qqq"),
            "{}",
            &shown.text[..40]
        );
        assert!(shown.text.ends_with('…'));
        assert!(shown.text.chars().count() <= EDIT_WINDOW_CHARS + 1);
    }

    /// The new keys are bound once each, in the field's own context.
    #[test]
    fn word_and_shift_keys_are_bound() {
        let keys: Vec<&str> = bindings().iter().map(|(k, _)| *k).collect();
        for key in [
            "alt-left",
            "alt-right",
            "shift-left",
            "shift-right",
            "shift-home",
            "shift-end",
            "cmd-shift-left",
            "cmd-shift-right",
            "alt-shift-left",
            "alt-shift-right",
        ] {
            assert_eq!(keys.iter().filter(|k| **k == key).count(), 1, "{key}");
        }
    }

    // ---- the pill at rest (P6) -----------------------------------------------------------------

    fn idle(url: &str) -> IdleLabel {
        idle_label(Some(&emblem_primitives::SiteUrl::parse(url).unwrap()))
    }

    /// A blank tab shows the placeholder, dimmed, with the search icon.
    #[test]
    fn a_blank_tab_shows_the_placeholder() {
        let label = idle_label(None);
        assert_eq!(label.text, "Search or enter an address");
        assert_eq!(
            (label.icon, label.dim, label.warn),
            (Icon::Search, true, false)
        );
    }

    /// An https page shows its host and a lock: no scheme, no path, no `www.`, no credentials.
    #[test]
    fn an_https_page_shows_the_host_and_a_lock() {
        for (url, host) in [
            ("https://example.com/a/b?c=d#e", "example.com"),
            ("https://www.example.com/", "example.com"),
            ("https://u:pw@a.example/x", "a.example"),
            ("https://news.example.com:443/", "news.example.com"),
            ("https://www.", "www."),
        ] {
            let Ok(parsed) = emblem_primitives::SiteUrl::parse(url) else {
                continue;
            };
            let label = idle_label(Some(&parsed));
            assert_eq!(label.text, host, "{url}");
            assert_eq!(
                (label.icon, label.dim, label.warn),
                (Icon::Lock, false, false),
                "{url}"
            );
        }
        // The port shows where the scheme does not give it.
        assert_eq!(idle("https://a.example:8443/").text, "a.example:8443");
    }

    /// A page that is not https is marked: a globe in the warning colour, the host (and port) as
    /// the loopback pages of a test show it.
    #[test]
    fn an_http_page_shows_the_host_and_a_marked_globe() {
        let label = idle("http://127.0.0.1:8080/index.html");
        assert_eq!(label.text, "127.0.0.1:8080");
        assert_eq!(
            (label.icon, label.dim, label.warn),
            (Icon::Globe, false, true)
        );
        assert_eq!(idle("http://a.example/").text, "a.example");
        assert_eq!(idle("http://a.example:80/").text, "a.example");
    }

    /// What is not a web page shows its whole address, and a look-alike name its `xn--` form.
    #[test]
    fn what_is_not_a_web_page_shows_its_address() {
        let settings = idle("emblem://settings");
        assert_eq!(settings.text, "emblem://settings");
        assert_eq!((settings.icon, settings.warn), (Icon::Globe, false));
        assert_eq!(idle("about:blank").text, "about:blank");
        // The punycode form, so `аpple.com` (Cyrillic а) cannot pass for the Latin one.
        assert!(idle("https://\u{430}pple.com/").text.starts_with("xn--"));
    }

    /// An address a page made 2 MiB long (or a host 20 MiB long) costs what a short one does: the
    /// label is cut at `IDLE_MAX_CHARS` and the address is not changed.
    #[test]
    fn a_huge_address_shows_a_short_label() {
        let host = format!("https://{}.example/", "h".repeat(60_000));
        if let Ok(parsed) = emblem_primitives::SiteUrl::parse(&host) {
            let label = idle_label(Some(&parsed));
            assert_eq!(label.text.chars().count(), IDLE_MAX_CHARS + 1);
            assert!(label.text.ends_with('…'));
        }
        let long = emblem_primitives::SiteUrl::parse(&format!(
            "emblem://settings?{}",
            "q".repeat(2 << 20)
        ));
        if let Ok(long) = long {
            let label = idle_label(Some(&long));
            assert_eq!(label.text.chars().count(), MAX_SHOWN_CHARS + 1);
        }
    }
}
