//! The address field: a single-line text input (the pinned GPUI has no ready-made one).
//!
//! It holds only what is being typed. It runs no command of its own in the address mode: it tells
//! the window what happened (`FieldEvent`), and the window runs `field.suggest` on each edit (the
//! params and the lines come from here, `suggest`, so they follow the mode) and `field.submit` on
//! Enter. While it is not being edited it shows the selected tab's address.
//!
//! **Modes (P3e, `FieldMode`).** `begin_mode` puts the field in one, empty or with its text all
//! selected, and gives it the keyboard (through the window's own path: it says `Clicked`):
//!
//! - `SearchTabs` (Search Tabs…, ⌘K with `tab_switching` on): the placeholder "Search open tabs";
//!   each edit asks `field.suggest {text, tabs: true}` (only open tabs, `tabs::find_open`), the
//!   first row is chosen; Up/Down move, ⌘K again moves down one row (`begin_mode` while the mode is
//!   on, while the field has the keyboard; without it ⌘K begins again and takes the keyboard back);
//!   Enter picks the chosen row (`tab.select`, the window's `pick`); with no tab to offer the
//!   panel shows one dim row, "No other open tabs" (`suggestions::NO_OTHER_TABS`), and Enter only
//!   closes the field. Esc ends it and the page has the keyboard.
//! - `Rename(tab)` (Tabs > Rename Tab…): the text is the tab's label, all selected, the placeholder
//!   "Tab name", no suggestions. A tab that keeps no name (a blank tab, an internal page, a reading
//!   view) is refused as the mode begins, by the command's own rule and words (`run_rename` with
//!   the tab's own name, which changes nothing). Enter runs `tab.rename {id, name}` (the one
//!   command the field runs itself: the window's Enter would submit an address) and closes the
//!   field; an empty text gives the title back (the command's rule), and on a tab with no name the
//!   text left as it began (its title) names nothing (`rename_name`). Esc, Tab, a click elsewhere
//!   or a change of the selected tab or space (`WindowView::browser_changed`, the P6 rule) end it
//!   without a rename (`[decided-by-agent]`: Search commits on a click elsewhere; a rename only on
//!   Enter is the safer of the two).
//!
//! A mode lasts only while the field has the keyboard: when it goes elsewhere (the new-tab page's
//! own box, another input) the window ends the edit and leaves the keyboard there
//! (`mode_left_behind`). Neither mode writes a history row, runs a search or loads a page. Ending
//! the edit (`end`) puts the field back in `Address`.
//!
//! **A site's name (address mode).** When what is typed is the start of the name of a site the person
//! has visited or bookmarked, the rest is filled in, selected, and the site's line is the chosen one
//! (`fill_in`): Enter opens the site's home page. To search instead, Backspace or Delete takes the
//! filled-in part away (and it is not filled in again until more is typed), or pick the "Search for"
//! line. Pasted text, text being composed and a private tab fill in nothing.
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
    Hsla, LayoutId, MouseButton, MouseDownEvent, Pixels, ShapedLine, SharedString, Style, TextRun,
    UTF16Selection, UnderlineStyle, Window, actions, div, prelude::*, px, relative,
};

use emblem_domain::clean_tab_name;
use emblem_primitives::TabId;
use serde_json::{Value, json};

use crate::app::{
    Browser, EditCopy, EditCut, EditPaste, EditSelectAll, FIELD_CONTEXT, with_browser,
};
use crate::ui::field_text::{EDIT_WINDOW_CHARS, FieldText, Windowed, clip_display, window_around};
use crate::ui::guarded;
use crate::ui::icons::{Icon, icon};
use crate::ui::suggestions::{self, Line, NO_OTHER_TABS};
use crate::ui::text_input::{
    PrepaintedLine, ScrolledDecorSpec, byte_at_pointer, follow_drag, paint_scrolled_line,
    prepaint_scrolled_decor, scrolled_range_bounds,
};
use crate::ui::theme::{Theme, chrome_theme};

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
        #[cfg(windows)]
        ("ctrl-left", Box::new(WordLeft)),
        #[cfg(windows)]
        ("ctrl-right", Box::new(WordRight)),
        #[cfg(windows)]
        ("ctrl-shift-left", Box::new(SelectWordLeft)),
        #[cfg(windows)]
        ("ctrl-shift-right", Box::new(SelectWordRight)),
        ("enter", Box::new(Submit)),
        ("escape", Box::new(Cancel)),
        ("up", Box::new(Up)),
        ("down", Box::new(Down)),
        ("tab", Box::new(FocusPage)),
    ]
}

/// What the address field is for (P3e): typing an address (`Address`, as always), searching the
/// open tabs (`SearchTabs`, ⌘K: only `OpenTab` rows, the first preselected) or renaming a tab
/// (`Rename`: the text is the tab's label, all selected, no suggestions). See the module docs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldMode {
    Address,
    SearchTabs,
    Rename(TabId),
}

/// Puts the field in `mode` and gives it the keyboard (Search Tabs…, Rename Tab…); ⌘K while Search
/// Tabs is on moves down one row instead. A tab switch ends the mode (the P6 `browser_changed`
/// rule: the window ends the edit, `end` puts the field back in `Address`).
pub fn begin_mode(field: &Entity<Field>, mode: FieldMode, window: &mut Window, cx: &mut App) {
    let focused = field.read(cx).focus.is_focused(window);
    field.update(cx, |field, cx| field.enter_mode(mode, focused, cx));
}

/// What `begin_mode` does, from the mode the field is in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Begin {
    /// The field goes into the mode, with its text.
    Enter,
    /// ⌘K again while Search Tabs is on and the field has the keyboard: down one row.
    Step,
}

/// `Begin` from the field's mode, whether it is being edited and has the keyboard (`focused`), and
/// the mode wanted. Without the keyboard (P3e review F2: it went to the new-tab page's box or
/// another input) ⌘K begins Search Tabs again, which gives the field the keyboard back, instead of
/// stepping rows no one sees.
fn begin_step(current: FieldMode, editing: bool, focused: bool, wanted: FieldMode) -> Begin {
    if editing && focused && current == FieldMode::SearchTabs && wanted == FieldMode::SearchTabs {
        Begin::Step
    } else {
        Begin::Enter
    }
}

/// Whether a mode (Search Tabs, Rename) is left behind: the field is being edited in it but no
/// longer has the keyboard (P3e review F2: a click in the new-tab page's own box, another input).
/// A mode lasts only while the field has the keyboard, so the window then ends the edit and leaves
/// the keyboard where the person put it (`WindowView::render`). The address mode keeps the P6
/// rules (its edit stays until Esc, a click elsewhere or a switch).
fn mode_left_behind(editing: bool, mode: FieldMode, focused: bool) -> bool {
    editing && mode != FieldMode::Address && !focused
}

/// What a rename's Enter sends as the name (P3e review F1): `None` closes the field and renames
/// nothing. `unnamed_label` is the label the rename began with when the tab had no name (its title
/// or host): that text unchanged (compared as the command would keep it, `clean_tab_name`) is no
/// rename, or the title would become a fixed name the tab keeps through every later page. Any
/// other text is sent: a changed one names the tab, an empty one gives the title back, and for a
/// named tab (`None`) what is typed is sent as it is (the command emits nothing when it is the
/// same name).
fn rename_name<'a>(unnamed_label: Option<&str>, text: &'a str) -> Option<&'a str> {
    match unnamed_label {
        Some(label) if clean_tab_name(label) == clean_tab_name(text) => None,
        _ => Some(text),
    }
}

/// `tab.rename {id, name}` (the one command the field runs): whether the engine took it. A refusal
/// is said by `Browser::ui` as a notice, in the command's words.
fn run_rename(browser: &Entity<Browser>, tab: TabId, name: &str, cx: &mut App) -> bool {
    with_browser(browser, cx, |b, cx| {
        b.ui("tab.rename", json!({ "id": tab.0, "name": name }), cx)
    })
    .is_some()
}

/// What Enter does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum EnterKey {
    /// Tell the window (`FieldEvent::Submit`): the address mode's submit, or Search Tabs' pick of
    /// the chosen row (one is always chosen while there are rows: `lines_for`).
    Submit,
    /// Rename the tab (`tab.rename`), then close the field.
    Rename(TabId),
    /// Close the field (Search Tabs with no row to pick: nothing is typed into a search).
    Close,
}

/// What Enter does in `mode`, with `tab_rows` open tabs offered (Search Tabs).
fn enter_key(mode: FieldMode, tab_rows: usize) -> EnterKey {
    match mode {
        FieldMode::Address => EnterKey::Submit,
        FieldMode::SearchTabs if tab_rows > 0 => EnterKey::Submit,
        FieldMode::SearchTabs => EnterKey::Close,
        FieldMode::Rename(tab) => EnterKey::Rename(tab),
    }
}

/// The dimmed words of an empty field being edited in `mode`.
fn placeholder_of(mode: FieldMode) -> &'static str {
    match mode {
        FieldMode::Address => PLACEHOLDER,
        FieldMode::SearchTabs => "Search open tabs",
        FieldMode::Rename(_) => "Tab name",
    }
}

/// `field.suggest`'s params for `text` in `mode`; none while renaming (no suggestions).
fn suggest_params(mode: FieldMode, text: &str) -> Option<Value> {
    match mode {
        FieldMode::Address => Some(json!({ "text": text })),
        FieldMode::SearchTabs => Some(json!({ "text": text, "tabs": true })),
        FieldMode::Rename(_) => None,
    }
}

/// The lines the window shows for `lines` (what `field.suggest` answered) in `mode`, the one chosen,
/// and how many open tabs are offered: the address mode's as they are and none chosen; Search Tabs'
/// with the first chosen, or the dim note alone when there is none; nothing while renaming.
fn lines_for(mode: FieldMode, lines: Vec<Line>) -> (Vec<Line>, Option<usize>, usize) {
    match mode {
        FieldMode::Address => (lines, None, 0),
        FieldMode::SearchTabs => {
            let tabs: Vec<Line> = lines
                .into_iter()
                .filter(|l| matches!(l, Line::OpenTab { .. }))
                .collect();
            if tabs.is_empty() {
                let note = Line::Note {
                    text: NO_OTHER_TABS.to_owned(),
                };
                (vec![note], None, 0)
            } else {
                let rows = tabs.len();
                (tabs, Some(0), rows)
            }
        }
        FieldMode::Rename(_) => (Vec::new(), None, 0),
    }
}

/// The suggestions for `text` as the field's mode wants them (`suggest_params`, `lines_for`): the
/// window's lines and the chosen one. The window calls this on every edit (`WindowView::suggest`).
pub fn suggest(
    field: &Entity<Field>,
    browser: &Entity<Browser>,
    text: &str,
    cx: &mut App,
) -> (Vec<Line>, Option<usize>) {
    let mode = field.read(cx).mode;
    let answer = match suggest_params(mode, text) {
        Some(params) => with_browser(browser, cx, |b, cx| b.ui("field.suggest", params, cx)),
        None => None,
    };
    let (lines, chosen, rows) = lines_for(mode, suggestions::lines_of(answer));
    let site = field.update(cx, |field, cx| {
        field.tab_rows = rows;
        cx.notify();
        fill_in(mode, &mut field.buf, &lines)
    });
    (lines, site.or(chosen))
}

/// Fills in the rest of the site's name in the address mode, when text was just typed and the first
/// of `lines` is a site it starts (`suggestions::completion`): that line is then the chosen one.
fn fill_in(mode: FieldMode, buf: &mut FieldText, lines: &[Line]) -> Option<usize> {
    if mode != FieldMode::Address || !buf.grew() {
        return None;
    }
    let rest = suggestions::completion(lines, buf.typed())?;
    buf.complete(&rest);
    Some(0)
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
    /// What the field is for (P3e; `Address` unless `begin_mode` said otherwise).
    mode: FieldMode,
    /// How many open tabs Search Tabs offers now (`suggest`): with none, Enter closes the field.
    tab_rows: usize,
    /// The label a rename began with, when the tab had no name (`rename_name`); `None` otherwise.
    rename_from: Option<String>,
    layout: Option<ShapedLine>,
    bounds: Option<Bounds<Pixels>>,
    /// A press in the line is still held: the pointer's moves select (`follow_drag`).
    selecting: bool,
    /// Horizontal pixel scroll keeping the caret visible while editing a line wider than `bounds`.
    scroll_x: f32,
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
            mode: FieldMode::Address,
            tab_rows: 0,
            rename_from: None,
            layout: None,
            bounds: None,
            selecting: false,
            scroll_x: 0.0,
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

    /// What the field is for now.
    pub fn mode(&self) -> FieldMode {
        self.mode
    }

    /// Whether the field's mode is left behind in `window` (`mode_left_behind`): the window ends
    /// the edit.
    pub fn mode_lost_keyboard(&self, window: &Window) -> bool {
        mode_left_behind(self.editing, self.mode, self.focus.is_focused(window))
    }

    /// Starts editing with `text`, all of it selected (⌘L, a click): the address mode.
    pub fn begin(&mut self, text: String, cx: &mut Context<Field>) {
        self.buf = FieldText::with_all_selected(text);
        self.editing = true;
        self.mode = FieldMode::Address;
        self.tab_rows = 0;
        self.rename_from = None;
        cx.notify();
    }

    /// Stops editing: the field shows the selected tab's address again, in the address mode.
    pub fn end(&mut self, cx: &mut Context<Field>) {
        self.editing = false;
        self.buf = FieldText::default();
        self.mode = FieldMode::Address;
        self.tab_rows = 0;
        self.rename_from = None;
        self.scroll_x = 0.0;
        cx.notify();
    }

    /// `begin_mode`: into `mode` with its text all selected (empty for Search Tabs, the tab's label
    /// for a rename, the address for the address mode), then the window gives the field the
    /// keyboard (`Clicked`: its `focus_field`, which keeps an edit that has begun) and asks for the
    /// mode's suggestions (`Edited`). ⌘K again in Search Tabs, with the field `focused`, is a step
    /// down. A rename of a tab that is not there does nothing; one the command refuses (a blank tab,
    /// an internal page, a reading view: P3e review F9) is refused now, before the field changes,
    /// by asking the command with the tab's own name (no change, so no event), whose refusal
    /// `Browser::ui` says.
    fn enter_mode(&mut self, mode: FieldMode, focused: bool, cx: &mut Context<Field>) {
        if begin_step(self.mode, self.editing, focused, mode) == Begin::Step {
            cx.emit(FieldEvent::Down);
            return;
        }
        let mut rename_from = None;
        let text = match mode {
            FieldMode::Address => self.address(cx),
            FieldMode::SearchTabs => String::new(),
            FieldMode::Rename(id) => {
                let state = self.browser.read(cx).state();
                let Some((label, name)) = state
                    .strip
                    .get(id)
                    .map(|tab| (tab.label().to_owned(), tab.name.clone()))
                else {
                    return;
                };
                if !run_rename(&self.browser, id, name.as_deref().unwrap_or(""), cx) {
                    return;
                }
                rename_from = name.is_none().then(|| label.clone());
                label
            }
        };
        self.rename_from = rename_from;
        self.mode = mode;
        self.tab_rows = 0;
        self.buf = FieldText::with_all_selected(text.clone());
        self.editing = true;
        self.scroll_x = 0.0;
        cx.emit(FieldEvent::Clicked);
        cx.emit(FieldEvent::Edited(text));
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
            let changed = self.buf.paste(&line);
            self.edited(changed, cx);
        }
    }

    fn submit(&mut self, _: &Submit, _: &mut Window, cx: &mut Context<Field>) {
        match enter_key(self.mode, self.tab_rows) {
            EnterKey::Submit => cx.emit(FieldEvent::Submit(self.buf.text().to_owned())),
            EnterKey::Close => cx.emit(FieldEvent::Cancel),
            EnterKey::Rename(tab) => {
                if let Some(name) = rename_name(self.rename_from.as_deref(), self.buf.text()) {
                    let name = name.to_owned();
                    run_rename(&self.browser, tab, &name, cx);
                }
                cx.emit(FieldEvent::Cancel);
            }
        }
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
        Some(scrolled_range_bounds(
            bounds,
            layout,
            shown(range.start),
            shown(range.end),
            self.scroll_x,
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
        let shown = layout.closest_index_for_x(local.x + px(self.scroll_x));
        // An index into the window that the line shows is an offset of the buffer.
        let bytes = self.windowed.as_ref().map_or(shown, |w| w.to_buffer(shown));
        Some(self.buf.utf16_at_bytes(bytes))
    }
}

impl Field {
    /// A press of the left button while the line is edited: the caret goes under the pointer, two
    /// clicks select a word, three the line, ⇧ extends (`FieldText::press`). Not while the pill is at
    /// rest (no line is drawn) or an input method has marked text.
    fn press(&mut self, event: &MouseDownEvent, cx: &mut Context<Field>) {
        if !self.editing || self.buf.marked().is_some() {
            return;
        }
        let (Some(bounds), Some(layout)) = (self.bounds, self.layout.as_ref()) else {
            return;
        };
        let at = byte_at_pointer(
            bounds,
            layout,
            self.scroll_x,
            self.windowed.as_ref(),
            event.position,
        );
        self.selecting = self.buf.press(at, event.click_count, event.modifiers.shift);
        cx.notify();
    }

    /// The pointer moved with the button held after a press: the selection follows it.
    fn drag_to(&mut self, at: gpui::Point<Pixels>, cx: &mut Context<Field>) {
        let (Some(bounds), Some(layout)) = (self.bounds, self.layout.as_ref()) else {
            return;
        };
        let at = byte_at_pointer(bounds, layout, self.scroll_x, self.windowed.as_ref(), at);
        self.buf.drag_to(at);
        cx.notify();
    }
}

impl Render for Field {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = chrome_theme(window.appearance(), self.browser.read(cx).state());
        let focused = self.focus.is_focused(window);
        let pill = self.style == FieldStyle::Pill;
        let text = || TextLine {
            field: cx.entity(),
            theme,
        };
        let line_box = || div().flex_1().min_w(px(0.)).overflow_hidden().child(text());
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
                .child(line_box())
                .into_any_element()
        } else {
            line_box().into_any_element()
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
                     event: &MouseDownEvent,
                     window: &mut Window,
                     cx: &mut Context<Field>| {
                        window.focus(&this.focus, cx);
                        // While the line is edited the press places the caret or selects; the
                        // press that starts the edit (the pill at rest) is `Clicked`'s alone.
                        this.press(event, cx);
                        cx.emit(FieldEvent::Clicked);
                    },
                )),
            )
            .flex()
            .items_center()
            .flex_1()
            .min_w(px(0.))
            .overflow_hidden()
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
///
/// In a raised window (`Finish::raised`) the pill is sunk into the card instead: a shade of black and a
/// fainter ring.
fn pill_veils(theme: Theme) -> (Hsla, Hsla) {
    let ink = Hsla::from(theme.ink);
    if theme.finish.raised() {
        let shade = if theme.dark { 0.24 } else { 0.05 };
        return (gpui::black().opacity(shade), ink.opacity(0.07));
    }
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
    // The host as Search Tabs matches it too (`find_open::pretty_host`, P3e): without `www.` (but
    // `www.` alone is left whole), with a port the scheme does not give by itself.
    match emblem_domain::tabs::find_open::pretty_host(url) {
        Some(text) => IdleLabel {
            text: clip_display(&text, IDLE_MAX_CHARS).into_owned(),
            icon: if secure { Icon::Lock } else { Icon::Globe },
            dim: false,
            warn: !secure,
        },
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
/// editing an empty field, the mode's `placeholder` (it stays while the field is focused and empty,
/// behind the caret); when not editing, the address, or the address mode's placeholder if there is
/// none.
fn shown_text(
    editing: bool,
    buf: &FieldText,
    placeholder: &str,
    address: impl FnOnce() -> String,
) -> Shown {
    let editing_placeholder = || Shown {
        text: placeholder.to_owned(),
        dim: true,
        window: None,
    };
    let placeholder = || Shown {
        text: PLACEHOLDER.to_owned(),
        dim: true,
        window: None,
    };
    if editing {
        if buf.text().is_empty() {
            editing_placeholder()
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
    type PrepaintState = PrepaintedLine;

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
    ) -> PrepaintedLine {
        let field = self.field.read(cx);
        let focused = field.focus.is_focused(window);
        let style = window.text_style();
        let Shown {
            text: shown,
            dim,
            window: cut,
        } = shown_text(
            field.editing,
            &field.buf,
            placeholder_of(field.mode),
            || field.shown_address(cx),
        );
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
        let typed = !field.buf.text().is_empty();
        let whole_selected = typed && selected.start == 0 && selected.end == field.buf.text().len();
        let show_decor = field.editing && focused;
        prepaint_scrolled_decor(
            ScrolledDecorSpec {
                bounds,
                caret_index: place(field.buf.caret()),
                selected_indices: place(selected.start)..place(selected.end),
                show_decor,
                typed: if field.editing { typed } else { true },
                focused_scroll: show_decor && typed && !whole_selected,
                prev_scroll: field.scroll_x,
                theme: self.theme,
            },
            line,
            cut,
        )
    }

    fn paint(
        &mut self,
        _: Option<&GlobalElementId>,
        _: Option<&gpui::InspectorElementId>,
        bounds: Bounds<Pixels>,
        _: &mut (),
        prepainted: &mut PrepaintedLine,
        window: &mut Window,
        cx: &mut App,
    ) {
        let focus = self.field.read(cx).focus.clone();
        window.handle_input(
            &focus,
            ElementInputHandler::new(bounds, self.field.clone()),
            cx,
        );
        follow_drag(
            window,
            &self.field,
            |field: &Field| field.selecting,
            Field::drag_to,
            |field: &mut Field| field.selecting = false,
        );
        let Some((line, scroll_x, windowed)) =
            paint_scrolled_line(bounds, prepainted, "the field's text", window, cx)
        else {
            return;
        };
        self.field.update(cx, |field, _| {
            field.layout = Some(line);
            field.bounds = Some(bounds);
            field.scroll_x = scroll_x;
            field.windowed = windowed;
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::measure::{chrome, finishes};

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
            for (finish, accent) in finishes()
                .into_iter()
                .flat_map(|finish| (0..8).map(move |accent| (finish, accent)))
            {
                let theme = chrome(dark, finish, accent);
                let (ground, ring) = pill_veils(theme);
                assert!(
                    ground.a > 0. && ground.a < 0.25 && ring.a > 0. && ring.a < 0.3,
                    "dark {dark}: veils, not solid greys ({ground:?}, {ring:?})"
                );
                let card = crate::ui::theme::frame_colours(accent, dark, finish).card;
                let seen = over(ground, card);
                assert_ne!(seen, gpui::Rgba::from(card), "the pill shows on the card");
                let ink = contrast(theme.ink, seen);
                let dim = contrast(theme.ink_dim, seen);
                assert!(
                    ink >= 4.5,
                    "{finish:?} accent {accent} dark {dark}: ink {ink:.2}:1"
                );
                assert!(
                    dim >= 3.,
                    "{finish:?} accent {accent} dark {dark}: dim {dim:.2}:1"
                );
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
            placeholder(shown_text(true, &empty, PLACEHOLDER, none)),
            (PLACEHOLDER.to_owned(), true)
        );
        assert_eq!(
            placeholder(shown_text(true, &empty, PLACEHOLDER, || {
                "https://a.example/".to_owned()
            })),
            (PLACEHOLDER.to_owned(), true),
            "the address is not shown while editing"
        );
        assert_eq!(
            placeholder(shown_text(true, &typed, PLACEHOLDER, none)),
            ("ab".to_owned(), false)
        );
        assert_eq!(
            placeholder(shown_text(false, &empty, PLACEHOLDER, none)),
            (PLACEHOLDER.to_owned(), true)
        );
        assert_eq!(
            placeholder(shown_text(false, &empty, PLACEHOLDER, || {
                "https://a.example/".to_owned()
            })),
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
            let shown = shown_text(true, &buf, PLACEHOLDER, String::new);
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
        let shown = shown_text(true, &short, PLACEHOLDER, String::new);
        assert_eq!(shown.text, "https://a.example/");
        assert!(shown.window.is_some_and(|w| !w.start_cut && !w.end_cut));
    }

    /// R-8: ⌘L on a long address (`begin` selects all) shows the start of it, with "…" after, as the
    /// field shows the address when it is not being edited.
    #[test]
    fn a_long_address_that_starts_an_edit_shows_its_start() {
        let address = format!("https://a.example/?{}", "q".repeat(2 << 20));
        let buf = FieldText::with_all_selected(address);
        let shown = shown_text(true, &buf, PLACEHOLDER, String::new);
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

    // ---- the modes (P3e) ----------------------------------------------------------------------

    fn tab_line(id: u64) -> Line {
        Line::OpenTab {
            id: TabId(id),
            title: format!("Tab {id}"),
        }
    }

    /// ⌘K enters Search Tabs (from any mode, editing or not); ⌘K again while it is on steps down;
    /// Rename Tab… always enters (a new rename). (Mutation: `Step` whatever the mode.)
    #[test]
    fn command_k_enters_search_tabs_then_steps_down() {
        let tabs = FieldMode::SearchTabs;
        let rename = FieldMode::Rename(TabId(3));
        assert_eq!(
            begin_step(FieldMode::Address, false, true, tabs),
            Begin::Enter
        );
        assert_eq!(
            begin_step(FieldMode::Address, true, true, tabs),
            Begin::Enter
        );
        assert_eq!(begin_step(rename, true, true, tabs), Begin::Enter);
        assert_eq!(begin_step(tabs, true, true, tabs), Begin::Step);
        // A mode left behind by an edit that ended is no mode.
        assert_eq!(begin_step(tabs, false, true, tabs), Begin::Enter);
        assert_eq!(begin_step(tabs, true, true, rename), Begin::Enter);
        assert_eq!(begin_step(rename, true, true, rename), Begin::Enter);
    }

    /// P3e review F2: a mode lasts only while the field has the keyboard. ⌘K steps only when the
    /// field has it; with the keyboard elsewhere (the new-tab page's box, another input) ⌘K begins
    /// Search Tabs again, which gives the field the keyboard back. And a mode whose field lost the
    /// keyboard is left behind (`mode_left_behind`): the window ends it, and the keyboard stays where
    /// the person put it. The address mode is not a mode here (the P6 rules keep its edit).
    /// (Mutations: `focused &&` dropped from `begin_step`; `!focused` dropped from
    /// `mode_left_behind`.)
    #[test]
    fn a_mode_lasts_only_while_the_field_has_the_keyboard() {
        let tabs = FieldMode::SearchTabs;
        let rename = FieldMode::Rename(TabId(3));
        assert_eq!(begin_step(tabs, true, false, tabs), Begin::Enter);
        assert_eq!(begin_step(tabs, true, true, tabs), Begin::Step);
        assert!(mode_left_behind(true, tabs, false));
        assert!(mode_left_behind(true, rename, false));
        assert!(!mode_left_behind(true, tabs, true));
        assert!(!mode_left_behind(true, rename, true));
        assert!(!mode_left_behind(false, tabs, false), "no edit, no mode");
        assert!(!mode_left_behind(true, FieldMode::Address, false));
        // `begin_mode` asks the field's focus in the window it is in.
        let source = include_str!("field.rs");
        let begin = &source[source.find("pub fn begin_mode(").unwrap()..];
        let begin = &begin[..begin.find("\n}\n").unwrap()];
        assert!(begin.contains(".is_focused(window)"), "{begin}");
    }

    /// P3e review F1: Rename Tab… then Enter on a tab with no name and the text as it began (its
    /// title or host) only closes the field: the title is not made a fixed name. A changed text
    /// is the name; an empty one clears (the command's rule: the title back); spaces or a hidden
    /// mark added to the title are no change (compared cleaned, as the command keeps it). A named
    /// tab began with no title to keep (`None`): what Enter sends is the name, as typed.
    /// (Mutation: `rename_name` always `Some`.)
    #[test]
    fn enter_on_an_unnamed_tab_with_its_title_unchanged_names_nothing() {
        let title = Some("Inbox (3) - Mail");
        assert_eq!(rename_name(title, "Inbox (3) - Mail"), None);
        assert_eq!(rename_name(title, " Inbox (3) - Mail\u{200B} "), None);
        assert_eq!(rename_name(title, "Mail"), Some("Mail"));
        assert_eq!(rename_name(title, ""), Some(""));
        // A title over the cap, unchanged, is not cut into a name either.
        let long = "t".repeat(140);
        assert_eq!(rename_name(Some(&long), &long), None);
        // A named tab: the text began as its name.
        assert_eq!(rename_name(None, "Work"), Some("Work"));
        assert_eq!(rename_name(None, "Play"), Some("Play"));
        assert_eq!(rename_name(None, ""), Some(""));
        // The field keeps the title only for a tab that had no name, and Enter goes through it.
        let source = include_str!("field.rs");
        let enter = &source[source.find("    fn enter_mode(&mut self").unwrap()..];
        let enter = &enter[..enter.find("\n    }\n").unwrap()];
        assert!(
            enter.contains("rename_from = name.is_none().then(|| label.clone());")
                && enter.contains("self.rename_from = rename_from;"),
            "{enter}"
        );
        let submit = &source[source.find("    fn submit(&mut self").unwrap()..];
        let submit = &submit[..submit.find("\n    }\n").unwrap()];
        assert!(
            submit.contains("rename_name(self.rename_from.as_deref(), self.buf.text())"),
            "{submit}"
        );
    }

    /// P3e review F9: Rename Tab… on a blank tab, an internal page or a reading view is refused
    /// when the mode begins, in Copy Address's words: `enter_mode` asks the command itself with the
    /// tab's own name (which renames nothing), and an error (said as a notice by `Browser::ui`)
    /// leaves the field as it was, before any of it changes. (Mutation: the ask taken out.)
    #[test]
    fn rename_tab_on_a_tab_that_keeps_no_name_is_refused_when_it_begins() {
        let source = include_str!("field.rs");
        let enter = &source[source.find("    fn enter_mode(&mut self").unwrap()..];
        let enter = &enter[..enter.find("\n    }\n").unwrap()];
        let ask = enter
            .find("if !run_rename(&self.browser, id, name.as_deref().unwrap_or(\"\"), cx) {")
            .unwrap_or_else(|| panic!("{enter}"));
        let changed = enter.find("self.mode = mode;").unwrap();
        assert!(ask < changed, "{enter}");
    }

    /// Search Tabs asks only for open tabs, the address mode as today, a rename asks nothing.
    /// (Mutation: `tabs: true` dropped.)
    #[test]
    fn each_mode_asks_for_its_own_suggestions() {
        assert_eq!(
            suggest_params(FieldMode::Address, "ab"),
            Some(json!({ "text": "ab" }))
        );
        assert_eq!(
            suggest_params(FieldMode::SearchTabs, ""),
            Some(json!({ "text": "", "tabs": true }))
        );
        assert_eq!(suggest_params(FieldMode::Rename(TabId(1)), "Work"), None);
    }

    /// Typing the start of a site's name fills in the rest and chooses its line; a deletion, another
    /// mode or no such site does neither. (Mutations: the `grew` or the mode guard dropped.)
    #[test]
    fn a_sites_name_is_filled_in_only_as_an_address_is_typed() {
        let lines = [Line::Url {
            url: "https://gemini.google.com/".to_owned(),
            title: String::new(),
            inline: true,
        }];
        let mut buf = FieldText::default();
        buf.insert("gemi");
        let mut typed = buf.clone();
        assert_eq!(fill_in(FieldMode::Address, &mut typed, &lines), Some(0));
        assert_eq!(typed.text(), "gemini.google.com");
        assert_eq!(typed.selected_text(), Some("ni.google.com"));
        for mode in [FieldMode::SearchTabs, FieldMode::Rename(TabId(1))] {
            let mut other = buf.clone();
            assert_eq!(fill_in(mode, &mut other, &lines), None);
            assert_eq!(other.text(), "gemi");
        }
        assert_eq!(fill_in(FieldMode::Address, &mut buf.clone(), &[]), None);
        typed.backspace();
        assert_eq!(fill_in(FieldMode::Address, &mut typed, &lines), None);
        assert_eq!(typed.text(), "gemi");
        // The whole name typed: nothing to fill in, and its line is still the chosen one.
        let mut whole = FieldText::default();
        whole.insert("gemini.google.com");
        assert_eq!(fill_in(FieldMode::Address, &mut whole, &lines), Some(0));
        assert_eq!(whole.selected_text(), None);
    }

    /// Search Tabs: the first row chosen (so ⌘K then Enter is the whole gesture), only tab rows;
    /// none to offer is one dim note, nothing chosen and Enter closes the field; the address mode's
    /// lines are as they were, none chosen; a rename shows none. (Mutation: the first row not
    /// chosen; the note chosen.)
    #[test]
    fn search_tabs_chooses_the_first_row_and_an_empty_one_shows_a_note() {
        let (lines, chosen, rows) =
            lines_for(FieldMode::SearchTabs, vec![tab_line(2), tab_line(5)]);
        assert_eq!((lines.len(), chosen, rows), (2, Some(0), 2));
        let (lines, chosen, rows) = lines_for(FieldMode::SearchTabs, Vec::new());
        assert_eq!(
            lines,
            [Line::Note {
                text: "No other open tabs".to_owned()
            }]
        );
        assert_eq!((chosen, rows), (None, 0));
        // A search row could never slip in.
        let search = Line::Search {
            query: "x".to_owned(),
        };
        let (lines, _, rows) = lines_for(FieldMode::SearchTabs, vec![search.clone(), tab_line(1)]);
        assert_eq!((lines, rows), (vec![tab_line(1)], 1));
        let (lines, chosen, _) = lines_for(FieldMode::Address, vec![search.clone()]);
        assert_eq!((lines, chosen), (vec![search.clone()], None));
        let (lines, chosen, _) = lines_for(FieldMode::Rename(TabId(1)), vec![search]);
        assert_eq!((lines.len(), chosen), (0, None));
    }

    /// Enter: the address mode submits; Search Tabs picks the chosen row (the window's `pick`) or,
    /// with no row, closes; a rename renames that tab. Never a submit while renaming (it would
    /// load or search what was typed). (Mutation: `Close` for an empty Search Tabs made `Submit`.)
    #[test]
    fn enter_in_each_mode() {
        assert_eq!(enter_key(FieldMode::Address, 0), EnterKey::Submit);
        assert_eq!(enter_key(FieldMode::SearchTabs, 2), EnterKey::Submit);
        assert_eq!(enter_key(FieldMode::SearchTabs, 0), EnterKey::Close);
        assert_eq!(
            enter_key(FieldMode::Rename(TabId(7)), 0),
            EnterKey::Rename(TabId(7))
        );
        assert_eq!(
            enter_key(FieldMode::Rename(TabId(7)), 3),
            EnterKey::Rename(TabId(7))
        );
    }

    /// The placeholders; an edit that ends (Esc, Tab, a click elsewhere, a tab or space switch:
    /// the window's `leave_field` calls `end`) puts the field back in the address mode, so a rename
    /// that was not entered runs nothing. (Mutation: `end` keeping the mode.)
    #[test]
    fn the_modes_placeholders_and_an_ended_edit_is_the_address_mode() {
        let empty = FieldText::default();
        let none = String::new;
        let words = |mode| shown_text(true, &empty, placeholder_of(mode), none).text;
        assert_eq!(words(FieldMode::SearchTabs), "Search open tabs");
        assert_eq!(words(FieldMode::Rename(TabId(1))), "Tab name");
        assert_eq!(words(FieldMode::Address), PLACEHOLDER);
        // Not editing: the address mode's placeholder whatever is left.
        assert_eq!(
            shown_text(false, &empty, "Tab name", none).text,
            PLACEHOLDER
        );
        let source = include_str!("field.rs");
        let end = &source[source.find("    pub fn end(&mut self").unwrap()..];
        let end = &end[..end.find("\n    }\n").unwrap()];
        assert!(end.contains("self.mode = FieldMode::Address;"), "{end}");
        let begin = &source[source.find("    pub fn begin(&mut self").unwrap()..];
        let begin = &begin[..begin.find("\n    }\n").unwrap()];
        assert!(begin.contains("self.mode = FieldMode::Address;"), "{begin}");
        // The only command the field runs is the rename (`run_rename`: on Enter, and asked when
        // the rename begins).
        let body = &source[..source.find("#[cfg(test)]").unwrap()];
        assert_eq!(body.matches("b.ui(\"tab.rename\"").count(), 1);
        assert!(!body.contains("b.ui(\"field.submit\""));
    }

    /// The window's two hooks (P3e Stream B's only lines in `window.rs`): its edits ask `suggest`
    /// (so the lines follow the mode), and the pill counts as on screen while a mode is on, so ⌘K
    /// or Rename Tab… on the new-tab page shows the pill instead of handing the edit to the page's
    /// box (only there: `pill_state` is told the mode, P3e review F7). (Mutation: either hook taken
    /// out.)
    #[test]
    fn the_window_asks_the_field_for_its_suggestions_and_shows_the_pill_in_a_mode() {
        let window = include_str!("window.rs");
        let suggest = &window[window.find("    fn suggest(&mut self").unwrap()..];
        let suggest = &suggest[..suggest.find("\n    }\n").unwrap()];
        assert!(
            suggest.contains("crate::ui::field::suggest(&self.field, &self.browser, text, cx)"),
            "{suggest}"
        );
        assert!(!suggest.contains("field.suggest"), "{suggest}");
        // P3e review F7: the mode is told to `pill_state` on its own, with the real tab position,
        // so a toolbar too narrow for the pill still hands the edit off in a mode.
        assert!(!window.contains("left && self.field.read(cx).mode() == FieldMode::Address,"));
        assert!(window.contains("field.mode() != FieldMode::Address,"));
        // P3e review F2: a mode that lost the keyboard ends in `render`, before any hand-off,
        // and the keyboard is not moved (no `focus_page` in that branch).
        let lost = &window[window.find("        if mode_lost {").unwrap()..];
        let lost = &lost[..lost.find("} else if pill.hand_off {").unwrap()];
        assert!(lost.contains("this.leave_field(cx)"), "{lost}");
        assert!(!lost.contains("focus_page"), "{lost}");
        assert!(window.contains("let mode_lost = field.mode_lost_keyboard(window);"));
    }

    #[test]
    fn both_pill_and_bar_clip_and_scroll_long_text() {
        let source = include_str!("field.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let render = &production[production.find("impl Render for Field").unwrap()..];
        let render = &render[..render.find("\n}\n").unwrap()];
        assert!(
            render.matches(".overflow_hidden()").count() >= 2,
            "both Pill and Bar modes must clip overflow inside the field: {render}"
        );
        assert!(
            production.contains("paint_scrolled_line")
                && production.contains("prepaint_scrolled_decor")
                && production.contains("scrolled_range_bounds")
                && production.contains("scroll_x"),
            "TextLine must share clipped horizontal scroll helpers when edited text overflows"
        );
        assert!(
            production.contains("closest_index_for_x(local.x + px(self.scroll_x))"),
            "Field::character_index_for_point must account for horizontal scroll_x"
        );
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
