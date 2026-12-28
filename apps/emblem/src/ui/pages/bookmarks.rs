//! The bookmarks page (`emblem://bookmarks`, ⌥⌘B): the tree of folders and links the person keeps.
//!
//! - Folders expand and collapse (a click on the row); a click on a link opens it, in the selected
//!   tab or in a new tab when the selected tab is an internal page (this one: `tab.navigate` would
//!   turn the tab into the page and lose the list).
//! - A bookmark's row, on hover, has **Edit…** (its name, folder and address: the card that ⇧⌘B
//!   opens on a bookmarked page, `ui::bookmark_card`) and **Remove**. A folder's has **Rename** (the
//!   title becomes a field), **Move to…** (a list of the folders the row may go into: not itself or
//!   anything inside it) and **Remove** (a folder with things in it asks first). The Bar is listed
//!   too and cannot be changed.
//! - **New folder** asks for a name and makes it in the root. **Import…** and **Export…** show the
//!   open and save panels of macOS (`emblem_sys_mac::panels`: at most 4 MiB is read, and the file is
//!   written where the person says); the text goes to `bookmark.import` and comes from
//!   `bookmark.export`. An import goes into a new folder, "Imported". Where the OS has no file
//!   panels yet (`platform::CAN_PICK_FILE`: Windows until W4) the two buttons are not shown.
//! - The search field filters with `BookmarkTree::find` (every word in a title or an address) and
//!   lists the matches flat, each with the folder it is in.
//!
//! At most `MAX_ROWS` rows are drawn; the rest are counted. The list is built from the state's
//! tree (`BrowserState::bookmarks`) and kept until the tree (`bookmarks_rev`), the search or the
//! collapsed folders change, never while drawing the same frame twice. Every button is
//! `Browser::ui`; chrome as the history page.

use std::collections::BTreeSet;

use emblem_domain::bookmarks::Kind;
use emblem_domain::{BookmarkTree, Life};
use emblem_engine::EngineError;
use emblem_primitives::{BookmarkId, ErrorCode};
use gpui::{
    AnyElement, App, AsyncApp, Context, Entity, FontWeight, IntoElement, MouseButton, Render,
    Subscription, Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use super::history;
use crate::app::{Browser, with_browser};
use crate::ui::notice::{Notice, generic};
use crate::ui::text_input::{InputEvent, TextInput};
use crate::ui::theme::Theme;

/// What the page says with nothing saved.
pub const EMPTY: &str = "The pages you bookmark will be listed here.";

/// The most rows drawn at once.
pub const MAX_ROWS: usize = 500;

/// The file name the save panel starts with.
pub const EXPORT_NAME: &str = "Emblem Bookmarks.html";

/// The most the open panel reads (the same as a document: 4 MiB).
const IMPORT_MAX_BYTES: usize = emblem_domain::bookmarks::MAX_DOC_BYTES;

// ---- what is listed ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowKind {
    /// A folder: whether what is in it is listed, and how many things it holds.
    Folder { expanded: bool, count: usize },
    /// A bookmark and its address.
    Link { url: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub id: BookmarkId,
    /// How far in the row is drawn: 0 at the top, and always 0 for a search result.
    pub depth: usize,
    pub title: String,
    pub kind: RowKind,
    /// For a search result: the folders it is in ("Reading › Deeper"); `None` at the top level.
    pub place: Option<String>,
    /// The Bar: listed, and not to be renamed, moved or removed.
    pub fixed: bool,
}

/// Why the list is empty, or that it is not.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Empty {
    Listed,
    /// Something was searched for and nothing matches.
    NoMatch,
    /// Nothing is saved yet.
    NoBookmarks,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Listing {
    pub rows: Vec<Row>,
    /// How many more rows there were than `MAX_ROWS`.
    pub more: usize,
    pub empty: Empty,
}

/// The folders `id` is in, from the top, as "Reading › Deeper" (the root, "Bookmarks", is left out);
/// `None` for a node in the root.
fn place_of(tree: &BookmarkTree, id: BookmarkId) -> Option<String> {
    let mut names = Vec::new();
    let mut at = tree.get(id).and_then(|i| i.parent);
    while let Some(folder) = at {
        if folder == BookmarkTree::ROOT {
            break;
        }
        let item = tree.get(folder)?;
        names.push(item.title.as_str());
        at = item.parent;
        if names.len() > emblem_domain::bookmarks::MAX_DEPTH {
            break;
        }
    }
    names.reverse();
    (!names.is_empty()).then(|| names.join(" \u{203a} "))
}

fn row_of(
    tree: &BookmarkTree,
    id: BookmarkId,
    depth: usize,
    collapsed: &BTreeSet<BookmarkId>,
    with_place: bool,
) -> Option<Row> {
    let item = tree.get(id)?;
    let kind = match &item.kind {
        Kind::Folder(children) => RowKind::Folder {
            expanded: !collapsed.contains(&id),
            count: children.len(),
        },
        Kind::Link(url) => RowKind::Link {
            url: url.display_without_credentials(),
        },
    };
    Some(Row {
        id,
        depth,
        title: item.title.clone(),
        kind,
        place: if with_place { place_of(tree, id) } else { None },
        fixed: id == BookmarkTree::BAR,
    })
}

/// What the page lists: the tree in order with its folders open or `collapsed`, or, for a `search`
/// that is not blank, what `BookmarkTree::find` finds, flat.
pub fn listing(tree: &BookmarkTree, collapsed: &BTreeSet<BookmarkId>, search: &str) -> Listing {
    let searching = !search.trim().is_empty();
    let mut rows = Vec::new();
    let mut total = 0_usize;
    if searching {
        let found = tree.find(search);
        total = found.len();
        for id in found.into_iter().take(MAX_ROWS) {
            rows.extend(row_of(tree, id, 0, collapsed, true));
        }
    } else {
        let mut stack: Vec<(BookmarkId, usize)> = tree
            .children(BookmarkTree::ROOT)
            .iter()
            .rev()
            .map(|id| (*id, 0))
            .collect();
        while let Some((id, depth)) = stack.pop() {
            total += 1;
            if rows.len() < MAX_ROWS {
                rows.extend(row_of(tree, id, depth, collapsed, false));
            }
            if !collapsed.contains(&id) {
                stack.extend(tree.children(id).iter().rev().map(|c| (*c, depth + 1)));
            }
        }
    }
    let empty = if searching && rows.is_empty() {
        Empty::NoMatch
    } else if !searching && tree.is_empty() {
        Empty::NoBookmarks
    } else {
        Empty::Listed
    };
    Listing {
        more: total.saturating_sub(rows.len()),
        rows,
        empty,
    }
}

/// The folders `id` may be moved into, in tree order with their depth: all of them, except `id`
/// itself and the folders inside it (`bookmark.move` refuses those). Empty for an id that is not
/// there.
pub fn move_targets(tree: &BookmarkTree, id: BookmarkId) -> Vec<(BookmarkId, usize, &str)> {
    if tree.get(id).is_none() {
        return Vec::new();
    }
    let mut out = Vec::new();
    // Below this depth is inside the folder being moved; `None` while not inside it.
    let mut inside: Option<usize> = None;
    for (folder, depth, title) in tree.folders() {
        if let Some(from) = inside
            && depth > from
        {
            continue;
        }
        inside = None;
        if folder == id {
            inside = Some(depth);
            continue;
        }
        out.push((folder, depth, title));
    }
    out
}

// ---- what the buttons do ----------------------------------------------------------------------

pub fn rename_params(id: BookmarkId, title: &str) -> Value {
    json!({ "id": id.0, "title": title })
}

pub fn move_params(id: BookmarkId, parent: BookmarkId) -> Value {
    json!({ "id": id.0, "parent": parent.0 })
}

pub fn remove_params(id: BookmarkId) -> Value {
    json!({ "id": id.0 })
}

pub fn new_folder_params(title: &str, parent: BookmarkId) -> Value {
    json!({ "title": title, "parent": parent.0 })
}

pub fn import_params(html: &str) -> Value {
    json!({ "html": html })
}

/// The command a click on a link runs (see the history page: the same rule).
pub fn open_command(selected_is_internal: bool, url: &str) -> (&'static str, Value) {
    history::open_command(selected_is_internal, url)
}

/// What is said after an import (the notice bar, `notice::for_result`): what it found when it
/// worked, and, when it was refused, why, in a sentence for each reason the command has: not a
/// bookmarks file, no web pages in it, a file over 4 MiB, more than 20,000 nodes, folders nested
/// too deep, the bookmarks full (20,000), or the document that would pass 4 MiB.
pub fn import_note(result: &Result<Value, EngineError>) -> String {
    let answer = match result {
        Ok(answer) => answer,
        Err(e) => {
            let has = |words: &str| e.message.contains(words);
            let why = match e.code {
                ErrorCode::BadParams if has("no web pages") => {
                    "the file has no web pages to bookmark (only http and https links are kept)."
                }
                ErrorCode::BadParams if has("no bookmarks") => {
                    "that does not look like a bookmarks file: it has no bookmarks in it."
                }
                ErrorCode::BadParams if has("bigger than 4 MiB") => {
                    "the file is bigger than 4 MiB."
                }
                ErrorCode::BadParams if has("more than 20,000") => {
                    "the file has more than 20,000 bookmarks and folders."
                }
                ErrorCode::BadParams if has("nests folders") => {
                    "its folders are nested more than 30 deep."
                }
                ErrorCode::Unavailable if has("as many bookmarks") => {
                    "your bookmarks are full (20,000 at most)."
                }
                ErrorCode::Unavailable if has("4 MiB Emblem keeps") => {
                    "your bookmarks would be bigger than the 4 MiB Emblem keeps."
                }
                code => return format!("Nothing was imported. {}", generic(code)),
            };
            return format!("Nothing was imported: {why}");
        }
    };
    let count = |key: &str| answer.get(key).and_then(Value::as_u64);
    let (Some(added), Some(skipped)) = (count("added"), count("skipped")) else {
        return "Imported.".to_owned();
    };
    let mut note = format!(
        "Imported {added} {}.",
        if added == 1 { "bookmark" } else { "bookmarks" }
    );
    if skipped > 0 {
        note.push_str(&format!(
            " {skipped} {} left out: only web pages can be bookmarked.",
            if skipped == 1 {
                "link was"
            } else {
                "links were"
            }
        ));
    }
    note
}

// ---- the view ---------------------------------------------------------------------------------

/// What the list was built for, so it is built again only when one of these moved.
struct Built {
    rev: u64,
    text: String,
    collapsed: BTreeSet<BookmarkId>,
    listing: Listing,
}

/// The page's view: it keeps the search field, which folders are collapsed, and what is being
/// renamed, moved, removed or made.
pub struct BookmarksPage {
    browser: Entity<Browser>,
    search: Entity<TextInput>,
    collapsed: BTreeSet<BookmarkId>,
    built: Option<Built>,
    /// A row being renamed, and its field (and what listens to it, until the rename is over).
    renaming: Option<(BookmarkId, Entity<TextInput>)>,
    rename_sub: Option<Subscription>,
    /// A row whose folder is being chosen.
    moving: Option<BookmarkId>,
    /// A folder that waits for a confirmation to be removed.
    removing: Option<BookmarkId>,
    /// The name of a new folder is being asked (and what listens to its field).
    new_folder: Option<Entity<TextInput>>,
    folder_sub: Option<Subscription>,
    _subscriptions: Vec<Subscription>,
}

impl BookmarksPage {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<BookmarksPage>) -> BookmarksPage {
        let search = cx
            .new(|cx| TextInput::new(String::new(), false, "Search bookmarks", cx).width(px(360.)));
        let subscriptions = vec![
            cx.observe(&search, |_, _, cx| cx.notify()),
            cx.subscribe(&search, |_, input, e: &InputEvent, cx| {
                // Escape empties the field.
                if matches!(e, InputEvent::Cancel) {
                    input.update(cx, |i, cx| i.clear(cx));
                }
            }),
            // The tree changed, or the page was selected: draw again.
            cx.observe(&browser, |_, _, cx| cx.notify()),
        ];
        BookmarksPage {
            browser,
            search,
            collapsed: BTreeSet::new(),
            built: None,
            renaming: None,
            rename_sub: None,
            moving: None,
            removing: None,
            new_folder: None,
            folder_sub: None,
            _subscriptions: subscriptions,
        }
    }

    /// The list for the tree, the search and the collapsed folders as they are now.
    fn listing(&mut self, cx: &App) -> Listing {
        let state = self.browser.read(cx).state();
        let text = self.search.read(cx).text().to_owned();
        let rev = state.bookmarks_rev;
        if let Some(b) = &self.built
            && b.rev == rev
            && b.text == text
            && b.collapsed == self.collapsed
        {
            return b.listing.clone();
        }
        let listing = listing(&state.bookmarks, &self.collapsed, &text);
        self.built = Some(Built {
            rev,
            text,
            collapsed: self.collapsed.clone(),
            listing: listing.clone(),
        });
        listing
    }

    fn run(
        &mut self,
        command: &'static str,
        params: Value,
        cx: &mut Context<BookmarksPage>,
    ) -> Option<Value> {
        with_browser(&self.browser, cx, |b, cx| b.ui(command, params, cx))
    }

    /// Puts `notice` in the notice bar.
    fn tell(&mut self, notice: Notice, cx: &mut Context<BookmarksPage>) {
        with_browser(&self.browser, cx, |b, cx| b.show_notice(notice, cx));
    }

    fn selected_is_internal(&self, cx: &App) -> bool {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .is_some_and(|t| t.life == Life::Internal)
    }

    /// Ends whatever is being asked (a rename, a folder to choose, a removal, a name).
    fn stop_asking(&mut self) {
        self.end_rename();
        self.moving = None;
        self.removing = None;
        self.end_new_folder();
    }

    /// A rename is over: its field and the listener on it go. (Nothing piles up: each rename has
    /// one subscription, and it is dropped here.)
    fn end_rename(&mut self) {
        self.renaming = None;
        self.rename_sub = None;
    }

    fn end_new_folder(&mut self) {
        self.new_folder = None;
        self.folder_sub = None;
    }

    fn button(
        &self,
        id: impl Into<gpui::ElementId>,
        label: &'static str,
        theme: Theme,
        cx: &mut Context<BookmarksPage>,
        on: impl Fn(&mut BookmarksPage, &mut Window, &mut Context<BookmarksPage>) + 'static,
    ) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .flex_none()
            .px(px(8.))
            .py(px(2.))
            .rounded(px(5.))
            .border_1()
            .border_color(theme.rule)
            .text_size(px(12.))
            .text_color(theme.ink)
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, window, cx| {
                    crate::platform::sys::trampoline::guard(|| on(this, window, cx));
                    cx.stop_propagation();
                }),
            )
            .child(label)
    }

    /// A field for a name: made, filled and given the keyboard. Enter and Escape come back as
    /// `InputEvent`s that `watch` turns into an answer.
    fn ask(
        &mut self,
        text: String,
        placeholder: &'static str,
        window: &mut Window,
        cx: &mut Context<BookmarksPage>,
    ) -> Entity<TextInput> {
        let input = cx.new(|cx| TextInput::new(text, false, placeholder, cx).width(px(280.)));
        let focus = input.read(cx).focus_handle().clone();
        window.focus(&focus, cx);
        input
    }

    // ---- the buttons' work ---------------------------------------------------------------

    fn start_rename(
        &mut self,
        id: BookmarkId,
        window: &mut Window,
        cx: &mut Context<BookmarksPage>,
    ) {
        let title = self
            .browser
            .read(cx)
            .state()
            .bookmarks
            .get(id)
            .map(|i| i.title.clone())
            .unwrap_or_default();
        self.stop_asking();
        let input = self.ask(title, "Name", window, cx);
        self.rename_sub = Some(
            cx.subscribe(&input, move |this, input, e: &InputEvent, cx| {
                match e {
                    InputEvent::Submit => {
                        let title = input.read(cx).text().to_owned();
                        if this.renaming.as_ref().is_some_and(|(r, _)| *r == id) {
                            this.end_rename();
                            this.run("bookmark.rename", rename_params(id, &title), cx);
                        }
                    }
                    InputEvent::Cancel => {
                        if this.renaming.as_ref().is_some_and(|(r, _)| *r == id) {
                            this.end_rename();
                        }
                    }
                    InputEvent::Next => {}
                }
                cx.notify();
            }),
        );
        self.renaming = Some((id, input));
        cx.notify();
    }

    fn start_new_folder(&mut self, window: &mut Window, cx: &mut Context<BookmarksPage>) {
        self.stop_asking();
        let input = self.ask(String::new(), "Folder name", window, cx);
        self.folder_sub = Some(cx.subscribe(&input, |this, input, e: &InputEvent, cx| {
            match e {
                InputEvent::Submit => {
                    let title = input.read(cx).text().to_owned();
                    this.make_folder(&title, cx);
                }
                InputEvent::Cancel => this.end_new_folder(),
                InputEvent::Next => {}
            }
            cx.notify();
        }));
        self.new_folder = Some(input);
        cx.notify();
    }

    fn make_folder(&mut self, title: &str, cx: &mut Context<BookmarksPage>) {
        if title.trim().is_empty() {
            return;
        }
        self.end_new_folder();
        self.run(
            "bookmark.newFolder",
            new_folder_params(title, BookmarkTree::ROOT),
            cx,
        );
    }

    /// **Remove**: a link, or a folder with nothing in it, goes at once; a folder with things in it
    /// asks first.
    fn remove(&mut self, id: BookmarkId, cx: &mut Context<BookmarksPage>) {
        let holds = !self
            .browser
            .read(cx)
            .state()
            .bookmarks
            .children(id)
            .is_empty();
        self.stop_asking();
        if holds {
            self.removing = Some(id);
        } else {
            self.run("bookmark.remove", remove_params(id), cx);
        }
        cx.notify();
    }

    /// **Import…**: the open panel; its answer comes back to `imported`.
    fn import(&mut self, cx: &mut Context<BookmarksPage>) {
        let weak = cx.entity().downgrade();
        let async_cx = cx.to_async();
        crate::platform::sys::panels::open_text_file(
            "Choose a bookmarks file (HTML) to import",
            IMPORT_MAX_BYTES,
            move |result| {
                async_cx
                    .spawn(async move |cx: &mut AsyncApp| {
                        crate::platform::sys::trampoline::guard(|| {
                            let _gone = weak.update(cx, |page, cx| page.imported(result, cx));
                        });
                    })
                    .detach();
            },
        );
    }

    fn imported(
        &mut self,
        result: Result<Option<String>, crate::platform::sys::panels::PanelError>,
        cx: &mut Context<BookmarksPage>,
    ) {
        match result {
            // The command says what it found, or why not, in the notice bar (`Browser::ui`).
            Ok(Some(html)) => {
                self.run("bookmark.import", import_params(&html), cx);
            }
            Ok(None) => {}
            Err(e) => self.tell(
                Notice::problem(format!("The file could not be read: {e}.")),
                cx,
            ),
        }
        cx.notify();
    }

    /// **Export…**: the text from `bookmark.export`, then the save panel.
    fn export(&mut self, cx: &mut Context<BookmarksPage>) {
        // If the command refuses, the notice bar says so (`Browser::ui`).
        let Some(answer) = self.run("bookmark.export", json!({}), cx) else {
            return;
        };
        let html = answer
            .get("html")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let weak = cx.entity().downgrade();
        let async_cx = cx.to_async();
        crate::platform::sys::panels::save_text_file(
            "Save your bookmarks as a file other browsers can import",
            EXPORT_NAME,
            html,
            move |result| {
                async_cx
                    .spawn(async move |cx: &mut AsyncApp| {
                        crate::platform::sys::trampoline::guard(|| {
                            let _gone = weak.update(cx, |page, cx| page.exported(result, cx));
                        });
                    })
                    .detach();
            },
        );
    }

    fn exported(
        &mut self,
        result: Result<bool, crate::platform::sys::panels::PanelError>,
        cx: &mut Context<BookmarksPage>,
    ) {
        match result {
            Ok(true) => self.tell(Notice::info("Bookmarks exported."), cx),
            Ok(false) => {}
            Err(e) => self.tell(
                Notice::problem(format!("The file could not be saved: {e}.")),
                cx,
            ),
        }
        cx.notify();
    }

    // ---- drawing -------------------------------------------------------------------------

    fn row(
        &self,
        n: usize,
        row: &Row,
        theme: Theme,
        cx: &mut Context<BookmarksPage>,
    ) -> AnyElement {
        let group: gpui::SharedString = format!("bookmark-row-{n}").into();
        let id = row.id;
        let indent = f32::from(u16::try_from(row.depth).unwrap_or(0)) * 18.;
        let renaming = self
            .renaming
            .as_ref()
            .filter(|(r, _)| *r == id)
            .map(|(_, input)| input.clone());

        let (mark, detail) = match &row.kind {
            RowKind::Folder { expanded, count } => (
                if *expanded { "\u{25be}" } else { "\u{25b8}" },
                match (&row.place, count) {
                    (Some(place), c) => format!("{place} \u{00b7} {c} in it"),
                    (None, 1) => "1 item".to_owned(),
                    (None, c) => format!("{c} items"),
                },
            ),
            RowKind::Link { url } => (
                "\u{2022}",
                match &row.place {
                    Some(place) => format!("{place} \u{00b7} {url}"),
                    None => url.clone(),
                },
            ),
        };

        let mut buttons = div().flex().flex_none().items_center().gap(px(6.));
        if !row.fixed {
            let hide = |d: gpui::Stateful<gpui::Div>| {
                d.invisible().group_hover(group.clone(), |s| s.visible())
            };
            buttons = match &row.kind {
                RowKind::Link { .. } => buttons.child(hide(self.button(
                    ("bookmark-edit", n),
                    "Edit\u{2026}",
                    theme,
                    cx,
                    move |this, _, cx| {
                        this.stop_asking();
                        with_browser(&this.browser, cx, |b, cx| b.edit_bookmark(id, cx));
                    },
                ))),
                RowKind::Folder { .. } => buttons
                    .child(hide(self.button(
                        ("bookmark-rename", n),
                        "Rename",
                        theme,
                        cx,
                        move |this, window, cx| {
                            this.start_rename(id, window, cx);
                        },
                    )))
                    .child(hide(self.button(
                        ("bookmark-move", n),
                        "Move to\u{2026}",
                        theme,
                        cx,
                        move |this, _, cx| {
                            this.stop_asking();
                            this.moving = Some(id);
                            cx.notify();
                        },
                    ))),
            };
            buttons = buttons.child(hide(self.button(
                ("bookmark-remove", n),
                "Remove",
                theme,
                cx,
                move |this, _, cx| {
                    this.remove(id, cx);
                },
            )));
        }

        let url = match &row.kind {
            RowKind::Link { url } => Some(url.clone()),
            RowKind::Folder { .. } => None,
        };
        let title: AnyElement = match renaming {
            Some(input) => div().child(input).into_any_element(),
            None => div()
                .text_size(px(13.))
                .text_color(theme.ink)
                .when(url.is_none(), |d| d.font_weight(FontWeight::MEDIUM))
                .truncate()
                .child(row.title.clone())
                .into_any_element(),
        };
        div()
            .id(("bookmark-row", n))
            .group(group)
            .flex()
            .items_center()
            .gap(px(8.))
            .py(px(7.))
            .pl(px(indent))
            .border_b_1()
            .border_color(theme.rule)
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    crate::platform::sys::trampoline::guard(|| match &url {
                        Some(url) => {
                            let internal = this.selected_is_internal(cx);
                            let (command, params) = open_command(internal, url);
                            this.run(command, params, cx);
                        }
                        None => {
                            if !this.collapsed.remove(&id) {
                                this.collapsed.insert(id);
                            }
                            cx.notify();
                        }
                    });
                }),
            )
            .child(
                div()
                    .flex_none()
                    .w(px(14.))
                    .text_size(px(11.))
                    .text_color(theme.ink_dim)
                    .child(mark),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .child(title)
                    .child(
                        div()
                            .text_size(px(11.))
                            .text_color(theme.ink_dim)
                            .truncate()
                            .child(detail),
                    ),
            )
            .child(buttons)
            .into_any_element()
    }

    /// The panel under the header: a name to ask, a folder to choose, a removal to confirm.
    fn panel(&self, theme: Theme, cx: &mut Context<BookmarksPage>) -> Option<AnyElement> {
        let tree_has = |id: BookmarkId, cx: &App| {
            self.browser
                .read(cx)
                .state()
                .bookmarks
                .get(id)
                .map(|i| i.title.clone())
        };
        if let Some(input) = &self.new_folder {
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(8.))
                    .child(input.clone())
                    .child(self.button(
                        "bookmark-folder-make",
                        "Create",
                        theme,
                        cx,
                        |this, _, cx| {
                            let title = this
                                .new_folder
                                .as_ref()
                                .map(|i| i.read(cx).text().to_owned())
                                .unwrap_or_default();
                            this.make_folder(&title, cx);
                            cx.notify();
                        },
                    ))
                    .child(self.button(
                        "bookmark-folder-cancel",
                        "Cancel",
                        theme,
                        cx,
                        |this, _, cx| {
                            this.new_folder = None;
                            cx.notify();
                        },
                    ))
                    .into_any_element(),
            );
        }
        if let Some(id) = self.removing {
            let name = tree_has(id, cx).unwrap_or_default();
            let held = self.browser.read(cx).state().bookmarks.children(id).len();
            return Some(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .py(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(13.))
                            .text_color(theme.ink)
                            .truncate()
                            .child(format!(
                                "Remove \u{201c}{name}\u{201d} and what is in it ({held} {})?",
                                if held == 1 { "item" } else { "items" }
                            )),
                    )
                    .child(self.button(
                        "bookmark-remove-go",
                        "Remove",
                        theme,
                        cx,
                        move |this, _, cx| {
                            this.removing = None;
                            this.run("bookmark.remove", remove_params(id), cx);
                            cx.notify();
                        },
                    ))
                    .child(self.button(
                        "bookmark-remove-cancel",
                        "Cancel",
                        theme,
                        cx,
                        |this, _, cx| {
                            this.removing = None;
                            cx.notify();
                        },
                    ))
                    .into_any_element(),
            );
        }
        if let Some(id) = self.moving {
            let state = self.browser.read(cx).state();
            let name = state
                .bookmarks
                .get(id)
                .map(|i| i.title.clone())
                .unwrap_or_default();
            let targets: Vec<(BookmarkId, usize, String)> = move_targets(&state.bookmarks, id)
                .into_iter()
                .map(|(f, d, t)| (f, d, t.to_owned()))
                .collect();
            let mut panel = div().flex().flex_col().gap(px(2.)).py(px(8.)).child(
                div()
                    .pb(px(4.))
                    .text_size(px(13.))
                    .text_color(theme.ink)
                    .truncate()
                    .child(format!("Move \u{201c}{name}\u{201d} to:")),
            );
            for (n, (folder, depth, title)) in targets.into_iter().enumerate() {
                let indent = f32::from(u16::try_from(depth).unwrap_or(0)) * 16.;
                panel = panel.child(
                    div()
                        .id(("bookmark-target", n))
                        .pl(px(indent + 8.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .text_size(px(12.))
                        .text_color(theme.ink)
                        .hover(|s| s.bg(theme.tab_hover))
                        .on_mouse_up(
                            MouseButton::Left,
                            cx.listener(move |this, _, _, cx| {
                                crate::platform::sys::trampoline::guard(|| {
                                    this.moving = None;
                                    this.run("bookmark.move", move_params(id, folder), cx);
                                    cx.notify();
                                });
                            }),
                        )
                        .child(format!("\u{25b8} {title}")),
                );
            }
            return Some(
                panel
                    .child(div().pt(px(4.)).child(self.button(
                        "bookmark-move-cancel",
                        "Cancel",
                        theme,
                        cx,
                        |this, _, cx| {
                            this.moving = None;
                            cx.notify();
                        },
                    )))
                    .into_any_element(),
            );
        }
        None
    }
}

impl Render for BookmarksPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        let listing = self.listing(cx);
        let searching = !self.search.read(cx).text().trim().is_empty();
        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .w_full()
            .pb(px(12.))
            .child(
                div()
                    .text_size(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child("Bookmarks"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(self.button(
                        "bookmarks-new-folder",
                        "New folder",
                        theme,
                        cx,
                        |this, window, cx| {
                            this.start_new_folder(window, cx);
                        },
                    ))
                    // The OS's file panels: where there are none (Windows until W4) the two buttons
                    // would do nothing, so they are not offered (`platform::CAN_PICK_FILE`).
                    .when(crate::platform::CAN_PICK_FILE, |row| {
                        row.child(self.button(
                            "bookmarks-import",
                            "Import\u{2026}",
                            theme,
                            cx,
                            |this, _, cx| {
                                this.import(cx);
                            },
                        ))
                        .child(self.button(
                            "bookmarks-export",
                            "Export\u{2026}",
                            theme,
                            cx,
                            |this, _, cx| {
                                this.export(cx);
                            },
                        ))
                    }),
            );
        let mut list = div().flex().flex_col().w_full();
        match listing.empty {
            Empty::NoMatch => {
                list = list.child(
                    div()
                        .py(px(24.))
                        .text_size(px(13.))
                        .text_color(theme.ink_dim)
                        .child("No bookmarks match."),
                );
            }
            Empty::NoBookmarks => {
                list = list.child(
                    div()
                        .py(px(8.))
                        .text_size(px(13.))
                        .text_color(theme.ink_dim)
                        .child(EMPTY),
                );
            }
            Empty::Listed => {}
        }
        for (n, row) in listing.rows.iter().enumerate() {
            list = list.child(self.row(n, row, theme, cx));
        }
        if listing.more > 0 {
            list = list.child(
                div()
                    .py(px(12.))
                    .text_size(px(12.))
                    .text_color(theme.ink_dim)
                    .child(format!(
                        "{} more are not shown. {}",
                        listing.more,
                        if searching {
                            "Search for more words to narrow them down."
                        } else {
                            "Fold a folder, or search."
                        }
                    )),
            );
        }
        div()
            .id("bookmarks-page")
            .size_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .items_center()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .max_w(px(720.))
                    .px(px(24.))
                    .py(px(28.))
                    .child(header)
                    .children(self.panel(theme, cx))
                    .child(div().pb(px(4.)).child(self.search.clone()))
                    .child(list),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::SiteUrl;
    use serde_json::json;

    const ROOT: BookmarkId = BookmarkTree::ROOT;
    const BAR: BookmarkId = BookmarkTree::BAR;

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    /// Bar: A. Root: Reading { B, Deeper { C } }, D.
    fn tree() -> (BookmarkTree, [BookmarkId; 6]) {
        let mut t = BookmarkTree::new();
        let a = t.add(BAR, "A", &url("https://a.example/")).unwrap().id;
        let reading = t.new_folder(ROOT, "Reading").unwrap();
        let b = t.add(reading, "B", &url("https://b.example/")).unwrap().id;
        let deeper = t.new_folder(reading, "Deeper").unwrap();
        let c = t.add(deeper, "C", &url("https://c.example/")).unwrap().id;
        let d = t.add(ROOT, "D", &url("https://d.example/")).unwrap().id;
        (t, [a, reading, b, deeper, c, d])
    }

    fn shown(l: &Listing) -> Vec<(usize, &str)> {
        l.rows.iter().map(|r| (r.depth, r.title.as_str())).collect()
    }

    #[test]
    fn the_tree_is_listed_in_order_with_its_depth() {
        let (t, _) = tree();
        let l = listing(&t, &BTreeSet::new(), "");
        assert_eq!(
            shown(&l),
            [
                (0, "Bar"),
                (1, "A"),
                (0, "Reading"),
                (1, "B"),
                (1, "Deeper"),
                (2, "C"),
                (0, "D")
            ]
        );
        assert_eq!(l.more, 0);
        // A folder says how many it holds, a link its address.
        assert!(matches!(
            &l.rows[2].kind,
            RowKind::Folder {
                expanded: true,
                count: 2
            }
        ));
        assert!(matches!(&l.rows[1].kind, RowKind::Link { url } if url == "https://a.example/"));
    }

    #[test]
    fn a_collapsed_folder_hides_what_is_in_it() {
        let (t, [_, reading, ..]) = tree();
        let collapsed = BTreeSet::from([reading]);
        let l = listing(&t, &collapsed, "");
        assert_eq!(shown(&l), [(0, "Bar"), (1, "A"), (0, "Reading"), (0, "D")]);
        assert!(matches!(
            &l.rows[2].kind,
            RowKind::Folder {
                expanded: false,
                count: 2
            }
        ));
        // Collapsing the Bar hides its link.
        let l = listing(&t, &BTreeSet::from([BAR]), "");
        assert_eq!(shown(&l)[..3], [(0, "Bar"), (0, "Reading"), (1, "B")]);
    }

    #[test]
    fn a_search_lists_what_find_finds_flat_and_ignores_collapsing() {
        let (t, [_, reading, ..]) = tree();
        let l = listing(&t, &BTreeSet::from([reading]), "c.example");
        assert_eq!(shown(&l), [(0, "C")]);
        let l = listing(&t, &BTreeSet::new(), "read");
        assert_eq!(shown(&l), [(0, "Reading")]);
        // What a result is in, so a person can tell two "Docs" apart.
        let l = listing(&t, &BTreeSet::new(), "c.example");
        assert_eq!(l.rows[0].place.as_deref(), Some("Reading \u{203a} Deeper"));
        assert!(listing(&t, &BTreeSet::new(), "zzzz").rows.is_empty());
        assert_eq!(listing(&t, &BTreeSet::new(), "zzzz").empty, Empty::NoMatch);
        // Nothing saved yet: the Bar is there, and the page says what to do.
        let none = listing(&BookmarkTree::new(), &BTreeSet::new(), "");
        assert_eq!(shown(&none), [(0, "Bar")]);
        assert_eq!(none.empty, Empty::NoBookmarks);
        assert_eq!(l.empty, Empty::Listed);
    }

    #[test]
    fn at_most_so_many_rows_are_drawn_and_the_rest_are_counted() {
        let mut t = BookmarkTree::new();
        for n in 0..(MAX_ROWS + 30) {
            t.add(BAR, "x", &url(&format!("https://a.example/{n}")))
                .unwrap();
        }
        let l = listing(&t, &BTreeSet::new(), "");
        assert_eq!(l.rows.len(), MAX_ROWS);
        // The Bar's own row and its links were all in the way: 31 more than were drawn.
        assert_eq!(l.more, 31);
    }

    #[test]
    fn move_targets_leave_out_the_node_and_what_is_inside_it() {
        let (t, [a, reading, b, deeper, _, d]) = tree();
        let names = |id| -> Vec<String> {
            move_targets(&t, id)
                .iter()
                .map(|(_, depth, title)| format!("{}{title}", "-".repeat(*depth)))
                .collect()
        };
        assert_eq!(names(a), ["Bookmarks", "-Bar", "-Reading", "--Deeper"]);
        assert_eq!(names(d), ["Bookmarks", "-Bar", "-Reading", "--Deeper"]);
        // A folder cannot go into itself or what it holds (the command would refuse it).
        assert_eq!(names(reading), ["Bookmarks", "-Bar"]);
        assert_eq!(names(deeper), ["Bookmarks", "-Bar", "-Reading"]);
        assert_eq!(names(b), ["Bookmarks", "-Bar", "-Reading", "--Deeper"]);
        assert!(move_targets(&t, BookmarkId(999)).is_empty());
    }

    #[test]
    fn the_buttons_run_the_commands_with_these_params() {
        assert_eq!(
            rename_params(BookmarkId(7), "New name"),
            json!({ "id": 7, "title": "New name" })
        );
        assert_eq!(
            move_params(BookmarkId(7), BookmarkId(3)),
            json!({ "id": 7, "parent": 3 })
        );
        assert_eq!(remove_params(BookmarkId(7)), json!({ "id": 7 }));
        assert_eq!(
            new_folder_params("Reading", ROOT),
            json!({ "title": "Reading", "parent": 1 })
        );
        assert_eq!(import_params("<DL></DL>"), json!({ "html": "<DL></DL>" }));
        // A click opens the page in the selected tab, or a new one from an internal page.
        assert_eq!(open_command(true, "https://a.example/").0, "tab.new");
        assert_eq!(open_command(false, "https://a.example/").0, "tab.navigate");
    }

    #[test]
    fn the_answer_of_import_is_read_for_the_notice() {
        let ok = |v: Value| import_note(&Ok(v));
        assert_eq!(
            ok(json!({ "added": 12, "skipped": 0, "folder": 9 })),
            "Imported 12 bookmarks."
        );
        assert_eq!(
            ok(json!({ "added": 1, "skipped": 1, "folder": 9 })),
            "Imported 1 bookmark. 1 link was left out: only web pages can be bookmarked."
        );
        assert_eq!(
            ok(json!({ "added": 3, "skipped": 4, "folder": 9 })),
            "Imported 3 bookmarks. 4 links were left out: only web pages can be bookmarked."
        );
        assert_eq!(ok(json!("something else")), "Imported.");
        // A refusal the notes know nothing of still says it was refused, in the words of its code.
        assert_eq!(
            import_note(&Err(EngineError::new(ErrorCode::Internal, "x"))),
            "Nothing was imported. Something went wrong inside Emblem."
        );
    }

    /// `bookmark.import` of `html` against `tree` through the real engine, as the window runs it:
    /// what the page says. (The refusal messages are the engine's: this is where a message that
    /// changes would stop being understood.)
    fn imported_note(tree: BookmarkTree, html: &str) -> String {
        use emblem_domain::BrowserState;
        use emblem_engine::{
            Call, Capabilities, Effect, Engine, Host, Outcome, Registry, WebEngine, cmds,
        };
        use emblem_primitives::SurfaceId;
        use std::sync::Arc;

        struct NoWeb;
        impl WebEngine for NoWeb {
            fn capabilities(&self) -> Capabilities {
                Capabilities::default()
            }
            fn apply(&mut self, _: &Effect) -> Result<Option<SurfaceId>, emblem_engine::WebError> {
                Ok(None)
            }
        }
        struct NoHost;
        impl Host for NoHost {
            fn persist(&mut self, _: emblem_store::Persisted<emblem_store::Record>) {}
            fn reply(&mut self, _: emblem_primitives::ReplyId, _: Result<Value, EngineError>) {}
        }
        let state = BrowserState {
            bookmarks: tree,
            ..BrowserState::default()
        };
        let mut engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            state,
            Arc::new(crate::wiring::SystemClock),
        );
        let result = engine
            .execute(
                "bookmark.import",
                import_params(html),
                Call::ui(),
                &mut NoWeb,
                &mut NoHost,
            )
            .map(|out| match out {
                Outcome::Ready(v) => v,
                Outcome::Pending(_) => Value::Null,
            });
        import_note(&result)
    }

    #[test]
    fn each_reason_an_import_is_refused_has_its_own_sentence() {
        let link = |n: usize| format!(r#"<DT><A HREF="https://a.example/{n}">x</A>"#);
        let many: String = (0..20_001).map(link).collect();
        // Not a bookmarks file, and a file of nothing but links that cannot be bookmarks.
        let cases: Vec<(&str, String, &str)> = vec![
            (
                "not a bookmarks file",
                "hello, this is a text file".to_owned(),
                "Nothing was imported: that does not look like a bookmarks file: it has no bookmarks in it.",
            ),
            (
                "only bookmarklets",
                r#"<DL><DT><A HREF="javascript:alert(1)">x</A><DT><A HREF="file:///etc/hosts">y</A></DL>"#
                    .to_owned(),
                "Nothing was imported: the file has no web pages to bookmark (only http and https links are kept).",
            ),
            (
                "over 4 MiB",
                " ".repeat(4 * 1024 * 1024 + 1),
                "Nothing was imported: the file is bigger than 4 MiB.",
            ),
            (
                "too many",
                format!("<DL>{many}</DL>"),
                "Nothing was imported: the file has more than 20,000 bookmarks and folders.",
            ),
            (
                "too deep",
                "<DL><DT><H3>f</H3>".repeat(60),
                "Nothing was imported: its folders are nested more than 30 deep.",
            ),
        ];
        for (what, html, want) in cases {
            assert_eq!(imported_note(BookmarkTree::new(), &html), want, "{what}");
        }
        // The tree has no room for what is in the file: 19,990 nodes, and a file of 100.
        let mut full = BookmarkTree::new();
        let mut folder = BookmarkTree::BAR;
        let mut n = 0_usize;
        while full.len() < 19_990 {
            if n.is_multiple_of(100) {
                folder = full
                    .new_folder(BookmarkTree::ROOT, &format!("f{n}"))
                    .unwrap();
            } else {
                full.add(folder, "x", &url(&format!("https://f.example/{n}")))
                    .unwrap();
            }
            n += 1;
        }
        let hundred: String = (0..100).map(link).collect();
        assert_eq!(
            imported_note(full, &format!("<DL>{hundred}</DL>")),
            "Nothing was imported: your bookmarks are full (20,000 at most)."
        );
        // The document would pass 4 MiB: 1,700 bookmarks of the biggest size are in already.
        let mut heavy = BookmarkTree::new();
        let mut folder = BookmarkTree::BAR;
        for n in 0..1_700_usize {
            if n.is_multiple_of(100) {
                folder = heavy
                    .new_folder(BookmarkTree::ROOT, &format!("f{n}"))
                    .unwrap();
            }
            let page = format!("https://h.example/{n}/{}", "p".repeat(1_900));
            heavy.add(folder, &"t".repeat(300), &url(&page)).unwrap();
        }
        let big_link = |n: usize| {
            format!(
                r#"<DT><A HREF="https://i.example/{n}/{}">{}</A>"#,
                "p".repeat(1_900),
                "t".repeat(300)
            )
        };
        let more: String = (0..400).map(big_link).collect();
        assert_eq!(
            imported_note(heavy, &format!("<DL>{more}</DL>")),
            "Nothing was imported: your bookmarks would be bigger than the 4 MiB Emblem keeps."
        );
    }

    #[test]
    fn the_export_file_has_a_name_a_browser_would() {
        assert_eq!(EXPORT_NAME, "Emblem Bookmarks.html");
    }
}
