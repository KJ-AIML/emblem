//! The card that edits a bookmark (issue #7): its name, its folder and its address, in the asking
//! pill (`ask_bar`), because a page's view covers whatever the main window paints over it.
//!
//! - What it edits and what is wrong with it are `bookmark_edit::BookmarkEdit`'s, which `Browser`
//!   holds: this view may leave the screen (behind a page's question, or while the address field is
//!   edited) and comes back with what was typed.
//! - **Folder** opens the folders in the form's place, since a list hanging from the pill would be
//!   cut at its edge.
//! - The keyboard: Tab and Shift-Tab go round the fields and the buttons (`next_stop`), Return in a
//!   field saves, Return or Space presses what the keyboard is on, Escape goes back from the
//!   folders and else cancels. The page and the rest of the window can be used meanwhile, and a click
//!   there does not close the card: what was typed would be lost.
//! - A button acts on mouse-up, and not in the half second after the card comes on screen
//!   (`dialog_banner::click_counts`): the second click of a double click on a page's question must
//!   not land on **Remove**.

use std::time::Instant;

use gpui::{
    AnyElement, Context, Entity, FocusHandle, KeyDownEvent, MouseButton, MouseMoveEvent,
    MouseUpEvent, ScrollHandle, Subscription, Window, div, point, prelude::*, px,
};

use emblem_primitives::BookmarkId;

use crate::app::{Browser, with_browser};
use crate::platform::sys::trampoline;
use crate::ui::ask_bar::{self, Tone};
use crate::ui::bookmark_edit::{Draft, also_in, folder_labels};
use crate::ui::dialog_banner::click_counts;
use crate::ui::guarded;
use crate::ui::icons::{Icon, icon};
use crate::ui::popover::{self, Content, Key, Outcome, Popover, Row};
use crate::ui::space_forms::CardView;
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::Theme;

/// The words before the fields take this much, and so do the pill's icon and paddings.
const LABEL_W: f32 = 56.;
const LABEL_GAP: f32 = 8.;
const AROUND_FORM: f32 = 68.;
/// A field is never narrower than this.
const FIELD_MIN_W: f32 = 80.;
/// The list of folders, at most: with its title and button it fits the pill of the smallest window.
const FOLDERS_H: f32 = 170.;

/// How wide the fields are in a pill `width` wide.
fn field_width(width: f32) -> f32 {
    (width - AROUND_FORM - LABEL_W - LABEL_GAP).max(FIELD_MIN_W)
}

/// Where the keyboard can be, in the order Tab goes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stop {
    Name,
    Folder,
    Address,
    Remove,
    Cancel,
    Save,
}

const STOPS: [Stop; 6] = [
    Stop::Name,
    Stop::Folder,
    Stop::Address,
    Stop::Remove,
    Stop::Cancel,
    Stop::Save,
];

/// The stop after `from` (before it, for `back`), round the ends; **Save** is left out while it
/// cannot be pressed.
fn next_stop(from: Stop, back: bool, can_save: bool) -> Stop {
    let stops: Vec<Stop> = STOPS
        .into_iter()
        .filter(|s| can_save || *s != Stop::Save)
        .collect();
    let after =
        |list: &mut dyn Iterator<Item = &Stop>| list.skip_while(|s| **s != from).nth(1).copied();
    if back {
        after(&mut stops.iter().rev()).or(stops.last().copied())
    } else {
        after(&mut stops.iter()).or(stops.first().copied())
    }
    .unwrap_or(Stop::Name)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Act {
    /// Not the card's: the field's, or nobody's.
    Pass,
    Move {
        back: bool,
    },
    Press(Stop),
    Cancel,
}

/// What a key does with the keyboard on `at`. A field answers its own Return, Escape and Tab
/// (`InputEvent`); only Shift-Tab comes here from one.
fn key_act(at: Stop, key: &str, shift: bool) -> Act {
    let field = matches!(at, Stop::Name | Stop::Address);
    match key {
        "tab" => Act::Move { back: shift },
        "escape" if !field => Act::Cancel,
        "enter" | "space" if !field => Act::Press(at),
        _ => Act::Pass,
    }
}

pub struct BookmarkCard {
    browser: Entity<Browser>,
    name: Entity<TextInput>,
    address: Entity<TextInput>,
    _inputs: Vec<Subscription>,
    _browser: Subscription,
    /// The folders, while one is being chosen.
    folders: Popover<BookmarkId, ()>,
    scroll: ScrollHandle,
    /// The keyboard, while it is on none of the two fields; `at` says where.
    keys: FocusHandle,
    at: Stop,
    shown_at: Instant,
    /// `also_in`'s line, and the bookmarks' revision it was made for.
    also: Option<(u64, Option<String>)>,
    room: ask_bar::Room,
}

impl BookmarkCard {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<BookmarkCard>) -> BookmarkCard {
        let observed = cx.observe(&browser, |_, _, cx| cx.notify());
        BookmarkCard {
            browser,
            name: field(String::new(), "Same as the address", cx),
            address: field(String::new(), "https://example.com", cx),
            _inputs: Vec::new(),
            _browser: observed,
            folders: Popover::default(),
            scroll: ScrollHandle::new(),
            keys: cx.focus_handle(),
            at: Stop::Name,
            shown_at: Instant::now(),
            also: None,
            room: ask_bar::Room::WIDEST,
        }
    }

    pub fn set_room(&mut self, room: ask_bar::Room) {
        self.room = room;
    }

    /// The card comes on screen (new, or back from behind a question): its fields hold the draft,
    /// and the name, all of it selected, has the keyboard.
    pub fn appeared(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<FocusHandle> {
        let draft = self.browser.read(cx).bookmark_edit()?.draft().clone();
        self.name = field(draft.title, "Same as the address", cx);
        self.address = field(draft.address, "https://example.com", cx);
        self._inputs.clear();
        for (stop, input) in [
            (Stop::Name, self.name.clone()),
            (Stop::Address, self.address.clone()),
        ] {
            self._inputs.push(cx.observe(&input, |this, _, cx| {
                trampoline::guard(|| this.typed(cx));
            }));
            self._inputs.push(cx.subscribe_in(
                &input,
                window,
                move |this, _, e: &InputEvent, window, cx| {
                    trampoline::guard(|| match e {
                        InputEvent::Submit => this.press(Stop::Save, window, cx),
                        InputEvent::Cancel => this.press(Stop::Cancel, window, cx),
                        InputEvent::Next => this.step(stop, false, window, cx),
                    });
                },
            ));
        }
        self.folders.close();
        self.also = None;
        self.at = Stop::Name;
        self.shown_at = Instant::now();
        Some(self.name.read(cx).focus_handle().clone())
    }

    /// The fields' text is the draft's.
    fn typed(&mut self, cx: &mut Context<Self>) {
        let Some(folder) = self
            .browser
            .read(cx)
            .bookmark_edit()
            .map(|e| e.draft().folder)
        else {
            return;
        };
        self.draft_is(folder, cx);
    }

    fn draft_is(&mut self, folder: BookmarkId, cx: &mut Context<Self>) {
        let draft = Draft {
            title: self.name.read(cx).text().to_owned(),
            address: self.address.read(cx).text().to_owned(),
            folder,
        };
        with_browser(&self.browser, cx, |b, cx| b.bookmark_typed(draft, cx));
    }

    fn can_save(&self, cx: &Context<Self>) -> bool {
        let browser = self.browser.read(cx);
        browser
            .bookmark_edit()
            .is_some_and(|e| e.fault(&browser.state().bookmarks).is_none())
    }

    // ---- the keyboard ----------------------------------------------------------------------------

    fn go(&mut self, to: Stop, window: &mut Window, cx: &mut Context<Self>) {
        self.at = to;
        let focus = match to {
            Stop::Name => self.name.read(cx).focus_handle().clone(),
            Stop::Address => self.address.read(cx).focus_handle().clone(),
            Stop::Folder | Stop::Remove | Stop::Cancel | Stop::Save => self.keys.clone(),
        };
        window.focus(&focus, cx);
        cx.notify();
    }

    fn step(&mut self, from: Stop, back: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.go(next_stop(from, back, self.can_save(cx)), window, cx);
    }

    /// Where the keyboard is: a click may have put it in a field since `at` was set.
    fn stop_now(&self, window: &Window, cx: &Context<Self>) -> Stop {
        if self.name.read(cx).focus_handle().is_focused(window) {
            Stop::Name
        } else if self.address.read(cx).focus_handle().is_focused(window) {
            Stop::Address
        } else {
            self.at
        }
    }

    fn key_down(&mut self, e: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let mods = e.keystroke.modifiers;
        if mods.control || mods.alt || mods.platform || mods.function {
            return;
        }
        let key = e.keystroke.key.as_str();
        if self.folders.is_open() {
            self.folder_key(key, window, cx);
            cx.stop_propagation();
            return;
        }
        let at = self.stop_now(window, cx);
        match key_act(at, key, mods.shift) {
            Act::Pass => return,
            Act::Move { back } => self.step(at, back, window, cx),
            Act::Press(stop) => self.press(stop, window, cx),
            Act::Cancel => self.press(Stop::Cancel, window, cx),
        }
        cx.stop_propagation();
    }

    // ---- the folders -----------------------------------------------------------------------------

    fn open_folders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let browser = self.browser.read(cx);
        let Some(chosen) = browser.bookmark_edit().map(|e| e.draft().folder) else {
            return;
        };
        let (folders, more) = folder_labels(&browser.state().bookmarks, chosen);
        let at = folders.iter().position(|(id, _)| *id == chosen);
        let mut rows: Vec<Row<BookmarkId>> = folders
            .into_iter()
            .map(|(id, label)| Row::item(label, id).checked(id == chosen))
            .collect();
        if more > 0 {
            rows.push(Row::status(format!("{more} more folders are not listed")));
        }
        let down = popover::opening_offset(&rows, FOLDERS_H);
        self.scroll.set_offset(point(px(0.), px(-down)));
        self.folders.open_menu(0., rows);
        if let Some(at) = at {
            self.folders.hover(at);
        }
        self.go(Stop::Folder, window, cx);
    }

    fn folder_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = Key::named(key) else {
            return;
        };
        match self.folders.key(key) {
            Outcome::Nothing => {}
            Outcome::Moved => {
                if let Some(row) = self.folders.focus() {
                    self.scroll.scroll_to_item(row);
                }
                cx.notify();
            }
            Outcome::Closed => self.go(Stop::Folder, window, cx),
            Outcome::Picked(folder) => self.chose(folder, window, cx),
        }
    }

    fn chose(&mut self, folder: BookmarkId, window: &mut Window, cx: &mut Context<Self>) {
        self.draft_is(folder, cx);
        self.go(Stop::Folder, window, cx);
    }

    // ---- the buttons -----------------------------------------------------------------------------

    fn press(&mut self, stop: Stop, window: &mut Window, cx: &mut Context<Self>) {
        match stop {
            Stop::Name | Stop::Address => {}
            Stop::Folder => self.open_folders(window, cx),
            Stop::Remove => with_browser(&self.browser, cx, |b, cx| b.bookmark_remove(cx)),
            Stop::Cancel => with_browser(&self.browser, cx, |b, cx| b.bookmark_cancel(cx)),
            Stop::Save => with_browser(&self.browser, cx, |b, cx| b.bookmark_save(cx)),
        }
    }

    /// `child` with a click on it: `on` runs when the button comes up and the card has been up long
    /// enough.
    fn clicked(
        child: gpui::Stateful<gpui::Div>,
        cx: &Context<Self>,
        on: impl Fn(&mut BookmarkCard, &mut Window, &mut Context<BookmarkCard>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        child.on_mouse_up(
            MouseButton::Left,
            cx.listener(guarded(
                move |this: &mut BookmarkCard,
                      _: &MouseUpEvent,
                      window: &mut Window,
                      cx: &mut Context<BookmarkCard>| {
                    if click_counts(this.shown_at, Instant::now()) {
                        on(this, window, cx);
                    }
                },
            )),
        )
    }

    fn button(
        label: &'static str,
        stop: Stop,
        theme: Theme,
        cx: &Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        let button = ask_bar::button(label, label, stop == Stop::Save, theme);
        Self::clicked(button, cx, move |this, window, cx| {
            this.press(stop, window, cx);
        })
    }

    /// One line of the form: its word, and the field.
    fn line(word: &'static str, theme: Theme, field: AnyElement) -> gpui::Div {
        div()
            .flex()
            .items_center()
            .gap(px(LABEL_GAP))
            .child(
                div()
                    .flex_none()
                    .w(px(LABEL_W))
                    .text_color(theme.ink_dim)
                    .child(word),
            )
            .child(field)
    }

    fn input(input: &Entity<TextInput>) -> AnyElement {
        div()
            .on_mouse_down(MouseButton::Left, |_, _, _| {
                trampoline::guard(ask_bar::take_keyboard);
            })
            .child(input.clone())
            .into_any_element()
    }

    /// The folder's box: the look of a field, and a click opens the folders.
    fn folder_box(
        &self,
        name: Option<String>,
        here: bool,
        theme: Theme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let shown = div()
            .id("bookmark-card-folder")
            .flex()
            .flex_none()
            .items_center()
            .gap(px(6.))
            .w(px(field_width(self.room.w)))
            .h(px(24.))
            .px(px(8.))
            .rounded(px(5.))
            .bg(theme.field)
            .border_1()
            .border_color(if here { theme.accent } else { theme.rule })
            .cursor_pointer()
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .truncate()
                    .child(name.unwrap_or_else(|| "Choose a folder".to_owned())),
            )
            .child(icon(Icon::ChevronDown, px(12.), theme.ink_dim.into()));
        Self::clicked(shown, cx, |this, window, cx| {
            ask_bar::take_keyboard();
            this.press(Stop::Folder, window, cx);
        })
        .into_any_element()
    }

    /// The folders, in the form's place.
    fn folder_list(&self, theme: Theme, cx: &mut Context<Self>) -> Option<AnyElement> {
        let Some(Content::Menu { rows, focus }) = self.folders.content() else {
            return None;
        };
        let list = popover::menu(rows, *focus, theme, &self.scroll, FOLDERS_H, |n, row| {
            let row = row.on_mouse_move(cx.listener(guarded(
                move |this: &mut BookmarkCard,
                      _: &MouseMoveEvent,
                      _: &mut Window,
                      cx: &mut Context<BookmarkCard>| {
                    if this.folders.hover(n) {
                        cx.notify();
                    }
                },
            )));
            Self::clicked(row, cx, move |this, window, cx| {
                if let Some(folder) = this.folders.pick(n) {
                    this.chose(folder, window, cx);
                }
            })
        });
        Some(
            div()
                .mt(px(4.))
                .rounded(px(popover::RADIUS))
                .border_1()
                .border_color(theme.rule)
                .overflow_hidden()
                .child(list)
                .into_any_element(),
        )
    }
}

fn field(
    text: String,
    placeholder: &'static str,
    cx: &mut Context<BookmarkCard>,
) -> Entity<TextInput> {
    cx.new(|cx| TextInput::new(text, false, placeholder, cx))
}

impl Render for BookmarkCard {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let browser = self.browser.read(cx);
        let state = browser.state();
        let Some(edit) = browser.bookmark_edit() else {
            return div().into_any_element();
        };
        if self.also.as_ref().map(|(rev, _)| *rev) != Some(state.bookmarks_rev) {
            self.also = Some((state.bookmarks_rev, also_in(&state.bookmarks, edit.id())));
        }
        let also = self.also.as_ref().and_then(|(_, line)| line.clone());
        let fault = edit.fault(&state.bookmarks);
        let can_save = fault.is_none();
        let wrong = fault.or_else(|| edit.refused().map(str::to_owned));
        let folder = state
            .bookmarks
            .get(edit.draft().folder)
            .map(|f| f.title.clone());
        let here = self.keys.is_focused(window).then_some(self.at);

        let width = px(field_width(self.room.w));
        for input in [&self.name, &self.address] {
            input.update(cx, |input, _| input.set_width(width));
        }
        let (words, buttons) = if let Some(list) = self.folder_list(theme, cx) {
            let back = ask_bar::button("bookmark-card-back", "Back", false, theme);
            let back = Self::clicked(back, cx, |this, window, cx| {
                this.folders.close();
                this.go(Stop::Folder, window, cx);
            });
            (
                div().child(ask_bar::title("Choose a folder")).child(list),
                div().child(back),
            )
        } else {
            let form = div()
                .flex()
                .flex_col()
                .gap(px(6.))
                .pt(px(6.))
                .pb(px(2.))
                .child(Self::line("Name", theme, Self::input(&self.name)))
                .child(Self::line(
                    "Folder",
                    theme,
                    self.folder_box(folder, here == Some(Stop::Folder), theme, cx),
                ))
                .child(Self::line("Address", theme, Self::input(&self.address)));
            let words = div()
                .child(ask_bar::title("Edit Bookmark"))
                .children(also.map(|line| div().text_color(theme.ink_dim).child(line)))
                .child(form)
                .children(wrong.map(|why| div().pt(px(4.)).text_color(theme.warn).child(why)));
            let mut buttons = div();
            for (label, stop) in [
                ("Remove", Stop::Remove),
                ("Cancel", Stop::Cancel),
                ("Save", Stop::Save),
            ] {
                let button = Self::button(label, stop, theme, cx)
                    .when(stop == Stop::Save && !can_save, |d| d.opacity(0.4));
                buttons = buttons.child(CardView::ringed(
                    here == Some(stop),
                    theme,
                    16.,
                    button.into_any_element(),
                ));
            }
            (words, buttons)
        };
        div()
            .id("bookmark-card")
            .track_focus(&self.keys)
            .on_key_down(cx.listener(guarded(Self::key_down)))
            .child(ask_bar::layout(
                ask_bar::badge(Icon::Bookmark, Tone::Site, theme),
                words.into_any_element(),
                buttons,
                true,
                self.room,
            ))
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::layout::{WINDOW_MIN_H, WINDOW_MIN_W};

    #[test]
    fn tab_goes_round_the_fields_and_the_buttons_both_ways() {
        let round = |back: bool, can_save: bool| {
            let mut at = Stop::Name;
            let mut seen = Vec::new();
            loop {
                seen.push(at);
                at = next_stop(at, back, can_save);
                if at == Stop::Name {
                    return seen;
                }
            }
        };
        assert_eq!(round(false, true), STOPS);
        assert_eq!(
            round(true, true),
            [
                Stop::Name,
                Stop::Save,
                Stop::Cancel,
                Stop::Remove,
                Stop::Address,
                Stop::Folder
            ]
        );
        // Save is passed over while it cannot be pressed.
        assert_eq!(round(false, false), STOPS[..5]);
        assert_eq!(next_stop(Stop::Name, true, false), Stop::Cancel);
    }

    #[test]
    fn a_key_presses_what_the_keyboard_is_on_and_leaves_a_fields_keys_to_the_field() {
        for field in [Stop::Name, Stop::Address] {
            for key in ["enter", "space", "escape", "a"] {
                assert_eq!(key_act(field, key, false), Act::Pass, "{field:?} {key}");
            }
            assert_eq!(key_act(field, "tab", true), Act::Move { back: true });
        }
        for stop in [Stop::Folder, Stop::Remove, Stop::Cancel, Stop::Save] {
            assert_eq!(key_act(stop, "enter", false), Act::Press(stop));
            assert_eq!(key_act(stop, "space", false), Act::Press(stop));
            assert_eq!(key_act(stop, "escape", false), Act::Cancel);
            assert_eq!(key_act(stop, "tab", false), Act::Move { back: false });
            assert_eq!(key_act(stop, "x", false), Act::Pass);
        }
    }

    /// The pill of the smallest window holds the card: the fields keep a usable width in it, and
    /// the list of folders leaves room for its title and its button.
    #[test]
    fn the_card_fits_the_smallest_window() {
        assert_eq!(field_width(ask_bar::MAX_W), 468.);
        assert!(field_width(WINDOW_MIN_W - 240.) >= 140.);
        assert_eq!(field_width(0.), FIELD_MIN_W);
        let tallest = ask_bar::place(
            ask_bar::Bar {
                x: 0.,
                y: 3.,
                w: WINDOW_MIN_W,
                h: 33.,
                left: 0.,
                right: 0.,
            },
            10_000.,
            WINDOW_MIN_H,
        )
        .unwrap()
        .h;
        // The title, the list, the gap, the button and the pill's paddings.
        assert!(22. + 4. + FOLDERS_H + 10. + 32. + 14. <= tallest);
    }

    /// The card is the pill's: it is drawn nowhere else, and every way to it is `edit_bookmark`.
    #[test]
    fn there_is_one_card_and_both_ways_open_it() {
        let pill = include_str!("ask_bar.rs");
        assert_eq!(pill.matches("BookmarkCard::new(").count(), 1);
        let app = include_str!("../app.rs");
        let ui = &app[app.find("    pub fn ui(").unwrap()..];
        let ui = &ui[..ui.find("let out = self.run(").unwrap()];
        assert!(
            ui.contains("if id == BOOKMARK_ADD") && ui.contains("self.edit_bookmark(kept, cx);"),
            "{ui}"
        );
        let page = include_str!("pages/bookmarks.rs");
        assert!(page.contains("b.edit_bookmark(id, cx)"));
    }
}
