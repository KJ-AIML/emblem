//! The internal pages (`emblem://…`): what the page slot draws, with GPUI, for a tab whose life
//! is `Life::Internal`. No web view is involved: the engine never makes one for these tabs.
//!
//! The downloads page (`downloads`), the history page (`history`), the bookmarks page
//! (`bookmarks`), the settings page (`settings`), the hidden-items page (`hidden`) and the
//! Passwords page (`passwords`, P4) are their own, and so is the Welcome page (`welcome`, issue #4).
//! The new-tab page (`newtab`) is the page of a blank tab, a tab with no address that no page
//! opened: it is not an `emblem://` page (the tab is not `Life::Internal`), the page slot draws it
//! where a web view would be placed (`newtab::shows`). The reader is not one of them:
//! it is a web view of static HTML (`emblem-web-wk`'s reading view), a tab with a view like any
//! other, so the slot hosts it as it does a page (`InternalPage::is_drawn`).
//! `view_for` picks the view of a page, `selected_page` the view the slot draws for the selected
//! tab, `slot_page` the element it draws.

pub mod bookmarks;
pub mod downloads;
pub mod hidden;
pub mod history;
pub mod newtab;
mod newtab_canvas;
pub mod passwords;
pub mod settings;
pub mod welcome;

use emblem_domain::{BrowserState, InternalPage, Life, Strip};
use gpui::{
    AnyElement, App, Entity, FontWeight, IntoElement, RenderOnce, Window, div, prelude::*, px,
};

use crate::app::Browser;
use crate::ui::theme::Theme;

/// One internal page, as the slot draws it: its title and what it says while it has nothing to
/// show.
#[derive(Debug, Clone, Copy, PartialEq, Eq, IntoElement)]
pub struct PageView {
    pub title: &'static str,
    pub empty: &'static str,
}

/// The view of `page`; `None` for the reader, which the window does not draw.
pub fn view_for(page: InternalPage) -> Option<PageView> {
    let empty = match page {
        InternalPage::History => history::EMPTY,
        InternalPage::Bookmarks => bookmarks::EMPTY,
        InternalPage::Downloads => downloads::EMPTY,
        InternalPage::Settings => settings::EMPTY,
        InternalPage::Hidden => hidden::EMPTY,
        InternalPage::Passwords => passwords::OFF,
        InternalPage::Welcome => "Welcome to Emblem.",
        InternalPage::Reader { .. } => return None,
    };
    Some(PageView {
        title: page.title(),
        empty,
    })
}

/// What the slot draws for an internal tab whose URL is no page (a session written by hand):
/// still no web view.
const UNKNOWN: PageView = PageView {
    title: "Page Not Found",
    empty: "Emblem has no page at this address.",
};

/// The view the slot draws for the selected tab: `Some` only when it is an internal page. The
/// slot places no web view then (the tab has none, so every page view is hidden).
pub fn selected_page(strip: &Strip) -> Option<PageView> {
    let tab = strip.selected_tab().filter(|t| t.life == Life::Internal)?;
    Some(
        tab.url
            .as_ref()
            .and_then(InternalPage::from_url)
            .and_then(view_for)
            .unwrap_or(UNKNOWN),
    )
}

/// The element the slot draws for the selected tab: the downloads page, the hidden-items page, the
/// history page, the bookmarks page and the settings page (the window's own views of them, which
/// keep their search), another page's view, or `None` for a web page.
pub fn slot_page(
    state: &BrowserState,
    theme: Theme,
    browser: &Entity<Browser>,
    history: &Entity<history::HistoryPage>,
    bookmarks: &Entity<bookmarks::BookmarksPage>,
    settings: &Entity<settings::SettingsPage>,
    welcome: &Entity<welcome::WelcomePage>,
) -> Option<AnyElement> {
    let view = selected_page(&state.strip)?;
    if view.title == InternalPage::Downloads.title() {
        return Some(downloads::page(state, theme, browser));
    }
    if view.title == InternalPage::Hidden.title() {
        return Some(hidden::page(state, theme, browser));
    }
    if view.title == InternalPage::Passwords.title() {
        return Some(passwords::page(state, browser));
    }
    if view.title == InternalPage::History.title() {
        return Some(history.clone().into_any_element());
    }
    if view.title == InternalPage::Bookmarks.title() {
        return Some(bookmarks.clone().into_any_element());
    }
    if view.title == InternalPage::Settings.title() {
        return Some(settings.clone().into_any_element());
    }
    if view.title == InternalPage::Welcome.title() {
        return Some(welcome.clone().into_any_element());
    }
    Some(view.into_any_element())
}

impl RenderOnce for PageView {
    fn render(self, window: &mut Window, _: &mut App) -> impl IntoElement {
        let theme = Theme::for_appearance(window.appearance());
        div()
            .size_full()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(8.))
            .child(
                div()
                    .text_size(px(22.))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.ink)
                    .child(self.title),
            )
            .child(
                div()
                    .text_size(px(13.))
                    .text_color(theme.ink_dim)
                    .child(self.empty),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{InternalPage, Life, Strip, Tab};
    use emblem_primitives::{Millis, SiteUrl, SurfaceId, TabId};

    const PAGES: [InternalPage; 7] = [
        InternalPage::History,
        InternalPage::Bookmarks,
        InternalPage::Downloads,
        InternalPage::Settings,
        InternalPage::Hidden,
        InternalPage::Passwords,
        InternalPage::Welcome,
    ];

    #[test]
    fn pages_view_for_each_page() {
        let mut titles = Vec::new();
        for page in PAGES {
            let view = view_for(page).unwrap();
            assert_eq!(view.title, page.title(), "{page:?}");
            assert!(!view.empty.is_empty(), "{page:?}");
            titles.push(view.title);
        }
        titles.sort_unstable();
        titles.dedup();
        assert_eq!(titles.len(), PAGES.len());
    }

    #[test]
    fn the_reader_has_no_view_to_draw() {
        // It is a web view of static HTML, hosted like any page: the window draws nothing for it.
        assert!(view_for(InternalPage::Reader { tab: TabId(1) }).is_none());
        let mut strip = Strip {
            tabs: vec![tab(1, "emblem://reader?tab=9", Life::Active)],
            selected: Some(TabId(1)),
            ..Strip::default()
        };
        assert!(selected_page(&strip).is_none(), "a reader tab with a view");
        // And an `Internal` tab that somehow has a reader address is "not found", not an article.
        strip.tabs[0].life = Life::Internal;
        strip.tabs[0].surface = None;
        assert_eq!(selected_page(&strip).map(|v| v.title), Some(UNKNOWN.title));
    }

    fn tab(id: u64, url: &str, life: Life) -> Tab {
        let mut t = Tab::new(TabId(id), Millis(0));
        t.url = Some(SiteUrl::parse(url).unwrap());
        t.life = life;
        t.surface = life.has_view().then_some(SurfaceId(id));
        t
    }

    #[test]
    fn the_slot_draws_a_page_only_for_a_selected_internal_tab() {
        let mut strip = Strip {
            tabs: vec![
                tab(1, "https://a.example/", Life::Active),
                tab(2, "emblem://downloads", Life::Internal),
            ],
            selected: Some(TabId(1)),
            ..Strip::default()
        };
        assert!(selected_page(&strip).is_none());
        strip.selected = Some(TabId(2));
        assert_eq!(
            selected_page(&strip).map(|v| v.title),
            Some(InternalPage::Downloads.title())
        );
        strip.selected = None;
        assert!(selected_page(&strip).is_none());
    }
}
