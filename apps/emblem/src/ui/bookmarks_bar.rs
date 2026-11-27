//! The bookmarks bar (F8, behind the `bookmarks_bar` flag, R6): a strip under the toolbar with the
//! links of the Bar folder (`BookmarkTree::BAR`), in order. It is drawn only while
//! `Settings.flags.bookmarks_bar` is on (`visible`); the Settings page that turns it on is
//! Task 8's. A click on a link navigates the selected tab (`tab.navigate`), or opens a new tab when
//! the selected tab is an internal page (`tab.new`: an internal tab cannot navigate). Nothing
//! here changes the state: it is `Browser::ui`.
//!
//! What does not fit the window goes behind **More**: the bar adds up what each item would take
//! (`item_width`, an estimate: a character is about 7 points) against the window's width, keeps
//! the first items that fit beside the More button, and lists the rest there. A folder in the Bar
//! is an item that lists its links the same way. The list opens as a second strip under the bar,
//! in the window's own layout, because a menu drawn over the page would be covered by the web
//! view (the suggestions need a window of their own for that reason, `suggestions`); the strip
//! pushes the page down, shows at most `STRIP_MAX` links, and closes when a link is clicked.

use emblem_domain::{BookmarkTree, BrowserState, Life};
use emblem_primitives::BookmarkId;
use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, MouseButton, Render, Subscription,
    Window, div, prelude::*, px,
};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::theme::{Theme, card_theme};

/// A title longer than this is cut in the bar (the tree keeps it whole).
pub const MAX_LABEL_CHARS: usize = 24;

/// About how wide a character is, in points, at the bar's 12 point type.
const CHAR_WIDTH: f32 = 7.;

/// What an item takes besides its text: its padding and the gap to the next.
const ITEM_PAD: f32 = 22.;

/// The widest an item is: the longest label (the cut one has a character more) and its padding.
pub const MAX_ITEM_WIDTH: f32 = 25. * CHAR_WIDTH + ITEM_PAD;

/// What the **More** button takes.
pub const MORE_WIDTH: f32 = 64.;

/// The most links the strip under the bar lists.
pub const STRIP_MAX: usize = 60;

/// One item of the bar or of the strip under it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarItem {
    pub id: BookmarkId,
    /// The title, cut to `MAX_LABEL_CHARS` characters and an ellipsis.
    pub label: String,
    /// The page it opens; `None` for a folder.
    pub url: Option<String>,
}

/// What the bar shows: the items that fit, and those behind **More**.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarPlan {
    pub shown: Vec<BarItem>,
    pub more: Vec<BarItem>,
}

/// Is the bar drawn? Only while the flag is on.
pub fn visible(state: &BrowserState) -> bool {
    state.settings.flags.bookmarks_bar
}

/// `title` as the bar writes it: at most `MAX_LABEL_CHARS` characters, then an ellipsis.
fn label_of(title: &str) -> String {
    if title.chars().count() <= MAX_LABEL_CHARS {
        return title.to_owned();
    }
    let mut cut: String = title.chars().take(MAX_LABEL_CHARS).collect();
    cut.push('\u{2026}');
    cut
}

/// About how wide the item with this label is, in points.
pub fn item_width(label: &str) -> f32 {
    let chars = u16::try_from(label.chars().count()).unwrap_or(u16::MAX);
    (f32::from(chars) * CHAR_WIDTH + ITEM_PAD).min(MAX_ITEM_WIDTH)
}

fn item_of(tree: &BookmarkTree, id: BookmarkId) -> Option<BarItem> {
    let item = tree.get(id)?;
    let (label, url) = match &item.kind {
        emblem_domain::bookmarks::Kind::Link(url) => (
            label_of(&item.title),
            Some(url.display_without_credentials()),
        ),
        emblem_domain::bookmarks::Kind::Folder(_) => (label_of(&item.title), None),
    };
    Some(BarItem { id, label, url })
}

/// What the bar shows in a window `width` points wide, or `None` while the flag is off. The Bar's
/// own children are the items, in order: links, and folders (which list their links when clicked).
/// A `width` of 0 or less (a window that is not laid out yet) shows everything.
pub fn plan(state: &BrowserState, width: f32) -> Option<BarPlan> {
    if !visible(state) {
        return None;
    }
    let tree = &state.bookmarks;
    let items: Vec<BarItem> = tree
        .children(BookmarkTree::BAR)
        .iter()
        .filter_map(|id| item_of(tree, *id))
        .collect();
    let all: f32 = items.iter().map(|i| item_width(&i.label)).sum();
    if width <= 0. || all <= width {
        return Some(BarPlan {
            shown: items,
            more: Vec::new(),
        });
    }
    // The first items that fit beside the More button, in order.
    let mut used = MORE_WIDTH;
    let mut fits = 0;
    for item in &items {
        let next = used + item_width(&item.label);
        if next > width {
            break;
        }
        used = next;
        fits += 1;
    }
    let mut shown = items;
    let more = shown.split_off(fits);
    Some(BarPlan { shown, more })
}

/// The links in the Bar's folder `folder`, in order, at most `STRIP_MAX`.
pub fn folder_items(state: &BrowserState, folder: BookmarkId) -> Vec<BarItem> {
    let tree = &state.bookmarks;
    tree.children(folder)
        .iter()
        .filter_map(|id| item_of(tree, *id))
        .filter(|item| item.url.is_some())
        .take(STRIP_MAX)
        .collect()
}

/// The command a click on a link runs: the selected tab goes to the page, or a new tab does when
/// the selected tab is an internal page.
pub fn click_command(selected_is_internal: bool, url: &str) -> (&'static str, Value) {
    if selected_is_internal {
        ("tab.new", json!({ "url": url }))
    } else {
        ("tab.navigate", json!({ "url": url }))
    }
}

/// What the strip under the bar lists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Open {
    /// What did not fit.
    More,
    /// The links of a folder in the Bar.
    Folder(BookmarkId),
}

/// The bar's view: the strip it has open, and a redraw whenever the browser changes.
pub struct BookmarksBar {
    browser: Entity<Browser>,
    open: Option<Open>,
    _subscription: Subscription,
}

impl BookmarksBar {
    pub fn new(browser: Entity<Browser>, cx: &mut Context<BookmarksBar>) -> BookmarksBar {
        let subscription = cx.observe(&browser, |_, _, cx| cx.notify());
        BookmarksBar {
            browser,
            open: None,
            _subscription: subscription,
        }
    }

    fn selected_is_internal(&self, cx: &gpui::App) -> bool {
        self.browser
            .read(cx)
            .state()
            .strip
            .selected_tab()
            .is_some_and(|t| t.life == Life::Internal)
    }

    fn button(
        &self,
        key: (&'static str, usize),
        label: String,
        bold: bool,
        theme: Theme,
        cx: &mut Context<BookmarksBar>,
        on: impl Fn(&mut BookmarksBar, &mut Context<BookmarksBar>) + 'static,
    ) -> AnyElement {
        div()
            .id(key)
            .flex_none()
            .px(px(8.))
            .py(px(3.))
            .rounded(px(5.))
            .text_size(px(12.))
            .text_color(theme.ink)
            .when(bold, |d| d.font_weight(FontWeight::MEDIUM))
            .whitespace_nowrap()
            .hover(|s| s.bg(theme.tab_hover))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(move |this, _, _, cx| {
                    crate::platform::sys::trampoline::guard(|| on(this, cx));
                }),
            )
            .child(label)
            .into_any_element()
    }

    /// A button for one item: a link opens its page, a folder opens its strip.
    fn item(
        &self,
        n: usize,
        item: &BarItem,
        theme: Theme,
        cx: &mut Context<BookmarksBar>,
    ) -> AnyElement {
        match &item.url {
            Some(url) => {
                let url = url.clone();
                self.button(
                    ("bar-link", n),
                    item.label.clone(),
                    false,
                    theme,
                    cx,
                    move |this, cx| {
                        let internal = this.selected_is_internal(cx);
                        let (command, params) = click_command(internal, &url);
                        this.open = None;
                        with_browser(&this.browser, cx, |b, cx| b.ui(command, params, cx));
                        cx.notify();
                    },
                )
            }
            None => {
                let id = item.id;
                let label = format!("{} \u{25be}", item.label);
                self.button(
                    ("bar-folder", n),
                    label,
                    true,
                    theme,
                    cx,
                    move |this, cx| {
                        this.open = if this.open == Some(Open::Folder(id)) {
                            None
                        } else {
                            Some(Open::Folder(id))
                        };
                        cx.notify();
                    },
                )
            }
        }
    }
}

impl Render for BookmarksBar {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let width: f32 = window.viewport_size().width.into();
        // On the card: the space's tint under the bar (`theme.bar`), not the neutral chrome.
        let (plan, state_empty, theme) = {
            let state = self.browser.read(cx).state();
            (
                plan(state, width),
                state.bookmarks.children(BookmarkTree::BAR).is_empty(),
                card_theme(window.appearance(), state),
            )
        };
        let Some(plan) = plan else {
            return div().into_any_element();
        };
        let mut row = div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(2.))
            .h(px(28.))
            .px(px(8.))
            .bg(theme.bar)
            .border_b_1()
            .border_color(theme.rule);
        if state_empty {
            row = row.child(
                div()
                    .text_size(px(12.))
                    .text_color(theme.ink_dim)
                    .child("Bookmarks you add are listed here."),
            );
        }
        for (n, item) in plan.shown.iter().enumerate() {
            row = row.child(self.item(n, item, theme, cx));
        }
        if !plan.more.is_empty() {
            row = row.child(div().flex_1()).child(self.button(
                ("bar-more", 0),
                "More \u{00bb}".to_owned(),
                true,
                theme,
                cx,
                |this, cx| {
                    this.open = if this.open == Some(Open::More) {
                        None
                    } else {
                        Some(Open::More)
                    };
                    cx.notify();
                },
            ));
        }
        // The strip under the bar, for More or a folder.
        let listed: Vec<BarItem> = match self.open {
            None => Vec::new(),
            Some(Open::More) => plan
                .more
                .iter()
                .filter(|i| i.url.is_some())
                .take(STRIP_MAX)
                .cloned()
                .collect(),
            Some(Open::Folder(id)) => folder_items(self.browser.read(cx).state(), id),
        };
        let strip = self.open.map(|_| {
            let mut strip = div()
                .flex()
                .flex_none()
                .flex_wrap()
                .items_center()
                .gap(px(2.))
                .px(px(8.))
                .py(px(3.))
                .bg(theme.bar)
                .border_b_1()
                .border_color(theme.rule);
            if listed.is_empty() {
                strip = strip.child(
                    div()
                        .text_size(px(12.))
                        .text_color(theme.ink_dim)
                        .child("Nothing here."),
                );
            }
            for (n, item) in listed.iter().enumerate() {
                strip = strip.child(self.item(1_000 + n, item, theme, cx));
            }
            strip
        });
        div()
            .flex()
            .flex_col()
            .flex_none()
            .child(row)
            .children(strip)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::BrowserState;
    use emblem_primitives::SiteUrl;
    use serde_json::json;

    fn state_with(links: &[(&str, &str)]) -> BrowserState {
        let mut st = BrowserState::default();
        for (title, page) in links {
            st.bookmarks
                .add(BookmarkTree::BAR, title, &SiteUrl::parse(page).unwrap())
                .unwrap();
        }
        st
    }

    #[test]
    fn bar_hidden_unless_flag() {
        let mut st = state_with(&[("Rust", "https://rust-lang.org/")]);
        // R6: a new feature is off until it is turned on (`Settings.flags.bookmarks_bar`).
        assert!(!st.settings.flags.bookmarks_bar);
        assert_eq!(plan(&st, 1_000.), None);
        assert!(!visible(&st));
        st.settings.flags.bookmarks_bar = true;
        assert!(visible(&st));
        let plan = plan(&st, 1_000.).unwrap();
        assert_eq!(plan.shown.len(), 1);
        assert_eq!(plan.shown[0].label, "Rust");
        assert!(plan.more.is_empty());
        // Back off: gone again, and the bookmarks are still there.
        st.settings.flags.bookmarks_bar = false;
        assert_eq!(super::plan(&st, 1_000.), None);
        assert_eq!(st.bookmarks.links().count(), 1);
    }

    #[test]
    fn an_empty_bar_is_still_a_bar() {
        let mut st = BrowserState::default();
        st.settings.flags.bookmarks_bar = true;
        let plan = plan(&st, 1_000.).unwrap();
        assert!(plan.shown.is_empty() && plan.more.is_empty());
    }

    #[test]
    fn only_the_bars_own_items_are_shown_in_order() {
        let mut st = state_with(&[
            ("First", "https://first.example/"),
            ("Second", "https://second.example/"),
        ]);
        st.settings.flags.bookmarks_bar = true;
        // A link in the root, and a folder in the Bar with a link inside: the folder is an item,
        // its links are not.
        st.bookmarks
            .add(
                BookmarkTree::ROOT,
                "Not on the bar",
                &SiteUrl::parse("https://root.example/").unwrap(),
            )
            .unwrap();
        let folder = st
            .bookmarks
            .new_folder(BookmarkTree::BAR, "Reading")
            .unwrap();
        st.bookmarks
            .add(
                folder,
                "Inside",
                &SiteUrl::parse("https://inside.example/").unwrap(),
            )
            .unwrap();
        let plan = plan(&st, 1_000.).unwrap();
        let labels: Vec<&str> = plan.shown.iter().map(|i| i.label.as_str()).collect();
        assert_eq!(labels, ["First", "Second", "Reading"]);
        assert_eq!(plan.shown[0].url.as_deref(), Some("https://first.example/"));
        assert_eq!(plan.shown[2].url, None);
        assert_eq!(plan.shown[2].id, folder);
        // What a folder lists when it is opened.
        let inside = folder_items(&st, folder);
        assert_eq!(inside.len(), 1);
        assert_eq!(inside[0].label, "Inside");
        assert!(folder_items(&st, BookmarkId(999)).is_empty());
    }

    #[test]
    fn what_does_not_fit_goes_to_more() {
        let links: Vec<(String, String)> = (0..20)
            .map(|i| (format!("Bookmark {i}"), format!("https://site{i}.example/")))
            .collect();
        let refs: Vec<(&str, &str)> = links
            .iter()
            .map(|(t, u)| (t.as_str(), u.as_str()))
            .collect();
        let mut st = state_with(&refs);
        st.settings.flags.bookmarks_bar = true;
        let wide = plan(&st, 10_000.).unwrap();
        assert_eq!((wide.shown.len(), wide.more.len()), (20, 0));
        let narrow = plan(&st, 600.).unwrap();
        assert!(!narrow.shown.is_empty() && !narrow.more.is_empty());
        assert_eq!(narrow.shown.len() + narrow.more.len(), 20);
        // The split keeps the order, and what is shown plus the More button fits.
        let used: f32 = narrow.shown.iter().map(|i| item_width(&i.label)).sum();
        assert!(used + MORE_WIDTH <= 600., "{used}");
        let mut all: Vec<&str> = narrow.shown.iter().map(|i| i.label.as_str()).collect();
        all.extend(narrow.more.iter().map(|i| i.label.as_str()));
        let want: Vec<String> = (0..20).map(|i| format!("Bookmark {i}")).collect();
        assert_eq!(all, want.iter().map(String::as_str).collect::<Vec<_>>());
        // Too narrow for any: everything is in More. A bar that is not laid out yet shows all.
        assert!(plan(&st, 10.).unwrap().shown.is_empty());
        assert_eq!(plan(&st, 0.).unwrap().shown.len(), 20);
    }

    #[test]
    fn long_titles_are_cut_in_the_bar_but_not_in_the_tree() {
        let long = "w".repeat(200);
        let mut st = state_with(&[(&long, "https://long.example/")]);
        st.settings.flags.bookmarks_bar = true;
        let plan = plan(&st, 1_000.).unwrap();
        assert!(plan.shown[0].label.chars().count() <= MAX_LABEL_CHARS + 1);
        assert!(plan.shown[0].label.ends_with('\u{2026}'));
        assert_eq!(st.bookmarks.links().next().unwrap().1.chars().count(), 200);
        assert!(item_width(&plan.shown[0].label) <= MAX_ITEM_WIDTH);
    }

    #[test]
    fn a_click_navigates_the_selected_tab_or_opens_a_tab_from_an_internal_page() {
        assert_eq!(
            click_command(false, "https://a.example/"),
            ("tab.navigate", json!({ "url": "https://a.example/" }))
        );
        assert_eq!(
            click_command(true, "https://a.example/"),
            ("tab.new", json!({ "url": "https://a.example/" }))
        );
    }
}
