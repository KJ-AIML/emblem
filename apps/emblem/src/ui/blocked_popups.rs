//! Blocked pop-ups (inv #9): what a page tried to open without a click or a key first
//! (`Tab::blocked`).
//!
//! - `badge`: beside a tab's title in the tab row, "⧉ N" when its page has blocked pop-ups.
//! - `bar`: for the selected tab only, a strip under the toolbar (in the window's chrome, so no
//!   page covers it): the newest `SHOWN` entries, each with **Open** (`popup.open`), and
//!   **Always allow <site>** (`popup.allowSite`), which a private or a bench tab does not offer
//!   (R4: such a tab never reaches the disk, so neither does its site). Once the site is on the
//!   allow list the bar says "Pop-ups allowed on <site>" instead (`allow_choice`). **Open** names the entry
//!   by its id, so it opens what the person saw even if the page added more since.
//!
//! Everything goes through `Browser::ui`.

use std::collections::BTreeSet;

use emblem_domain::{BrowserState, Persistence, Tab, popups};
use emblem_primitives::PopupId;
use gpui::{AnyElement, App, Entity, MouseButton, div, prelude::*, px};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::theme::Theme;

/// How many entries the bar shows; the rest are counted ("+3 more").
pub const SHOWN: usize = 3;

/// The entries the bar shows for `tab`, newest first: (id, label). The label is the host (or
/// "a blank page").
pub fn entries(tab: &Tab) -> Vec<(PopupId, String)> {
    tab.blocked
        .iter()
        .rev()
        .take(SHOWN)
        .map(|p| {
            let label = p
                .url
                .as_ref()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_else(|| "a blank page".to_owned());
            (p.id, label)
        })
        .collect()
}

/// The site **Always allow** names for `tab`; `None` for a tab that never reaches the disk (a
/// private or a bench tab, R4: `popup.allowSite` refuses it too) or a page with no site, so the
/// bar does not offer it.
pub fn allow_site(tab: &Tab) -> Option<String> {
    if tab.persistence() == Persistence::Never {
        return None;
    }
    tab.url.as_ref().and_then(popups::site_of)
}

/// What the bar's right end shows about the tab's site (`allow_choice`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AllowChoice {
    /// **Always allow <site>** (`popup.allowSite`).
    Offer(String),
    /// The site is on the allow list already (the person chose **Always allow**, here or in
    /// another tab): the bar says so instead of offering it again, so the choice shows at once.
    Allowed(String),
    /// Nothing: a private or a bench tab, or a page with no site.
    Nothing,
}

/// What the bar offers for `tab`, given the allow list `allowed` (`Settings::popup_sites`).
pub fn allow_choice(allowed: &BTreeSet<String>, tab: &Tab) -> AllowChoice {
    match allow_site(tab) {
        Some(site) if allowed.contains(&site) => AllowChoice::Allowed(site),
        Some(site) => AllowChoice::Offer(site),
        None => AllowChoice::Nothing,
    }
}

/// "⧉ N" for a tab with blocked pop-ups.
pub fn badge(tab: &Tab, theme: Theme) -> Option<AnyElement> {
    if tab.blocked.is_empty() {
        return None;
    }
    Some(
        div()
            .flex_none()
            .px(px(4.))
            .rounded(px(4.))
            .bg(theme.tile)
            .text_size(px(10.))
            .text_color(theme.warn)
            .child(format!("\u{29c9} {}", tab.blocked.len()))
            .into_any_element(),
    )
}

fn run(browser: &Entity<Browser>, id: &'static str, params: Value, cx: &mut App) {
    with_browser(browser, cx, |b, cx| b.ui(id, params, cx));
}

fn button(
    key: (&'static str, u64),
    label: String,
    theme: Theme,
    browser: &Entity<Browser>,
    command: &'static str,
    params: Value,
) -> impl IntoElement {
    let browser = browser.clone();
    div()
        .id(key)
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(5.))
        .border_1()
        .border_color(theme.rule)
        .hover(|s| s.bg(theme.tab_hover))
        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
            run(&browser, command, params.clone(), cx);
        })
        .child(label)
}

/// The bar for the selected tab, when its page has blocked pop-ups.
pub fn bar(state: &BrowserState, theme: Theme, browser: &Entity<Browser>) -> Option<AnyElement> {
    let tab = state
        .strip
        .selected_tab()
        .filter(|t| !t.blocked.is_empty())?;
    let id = tab.id.0;
    let shown = entries(tab);
    let more = tab.blocked.len().saturating_sub(shown.len());
    let mut row = div()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(6.))
        .h(px(30.))
        .px(px(10.))
        .bg(theme.bar)
        .border_b_1()
        .border_color(theme.rule)
        .text_size(px(12.))
        .text_color(theme.ink)
        .child(
            div()
                .flex_none()
                .text_color(theme.warn)
                .child(format!("Pop-ups blocked ({})", tab.blocked.len())),
        );
    for (popup, label) in shown {
        row = row
            .child(div().flex_none().text_color(theme.ink_dim).child(label))
            .child(button(
                ("popup-open", popup.0),
                "Open".to_owned(),
                theme,
                browser,
                "popup.open",
                json!({ "tab": id, "id": popup.0 }),
            ));
    }
    if more > 0 {
        row = row.child(
            div()
                .flex_none()
                .text_color(theme.ink_dim)
                .child(format!("+{more} more")),
        );
    }
    row = row.child(div().flex_1());
    match allow_choice(&state.settings.popup_sites, tab) {
        AllowChoice::Offer(site) => {
            row = row.child(button(
                ("popup-allow", id),
                format!("Always allow {site}"),
                theme,
                browser,
                "popup.allowSite",
                json!({ "tab": id }),
            ));
        }
        AllowChoice::Allowed(site) => {
            row = row.child(
                div()
                    .flex_none()
                    .text_color(theme.ink_dim)
                    .child(format!("Pop-ups allowed on {site}")),
            );
        }
        AllowChoice::Nothing => {}
    }
    Some(row.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::BlockedPopup;
    use emblem_domain::TabOrigin;
    use emblem_primitives::{Millis, SiteUrl, TabId};

    fn tab_with(n: u64, private: bool) -> Tab {
        let mut t = Tab::new(TabId(1), Millis(0));
        t.url = Some(SiteUrl::parse("https://www.news.example/a").unwrap());
        t.private = private;
        for i in 0..n {
            t.blocked.push(BlockedPopup {
                id: PopupId(10 + i),
                url: Some(SiteUrl::parse(&format!("https://ads{i}.example/")).unwrap()),
            });
        }
        t.blocked.push(BlockedPopup {
            id: PopupId(99),
            url: None,
        });
        t
    }

    #[test]
    fn the_bar_shows_the_newest_entries_first() {
        let t = tab_with(4, false);
        assert_eq!(
            entries(&t),
            [
                (PopupId(99), "a blank page".to_owned()),
                (PopupId(13), "ads3.example".to_owned()),
                (PopupId(12), "ads2.example".to_owned()),
            ]
        );
    }

    #[test]
    fn always_allow_names_the_site_but_never_for_a_private_or_bench_tab() {
        assert_eq!(
            allow_site(&tab_with(1, false)),
            Some("news.example".to_owned())
        );
        assert_eq!(allow_site(&tab_with(1, true)), None);
        let mut bench = tab_with(1, false);
        bench.origin = TabOrigin::Bench;
        assert_eq!(allow_site(&bench), None);
    }

    /// F-G: after **Always allow** the bar no longer offers it: it says the site is allowed, and
    /// the entries already blocked keep their **Open**.
    #[test]
    fn after_always_allow_the_bar_says_so_instead_of_offering_it_again() {
        let t = tab_with(2, false);
        let none = BTreeSet::new();
        assert_eq!(
            allow_choice(&none, &t),
            AllowChoice::Offer("news.example".to_owned())
        );
        let allowed = BTreeSet::from(["news.example".to_owned()]);
        assert_eq!(
            allow_choice(&allowed, &t),
            AllowChoice::Allowed("news.example".to_owned())
        );
        assert_eq!(entries(&t).len(), 3, "the blocked ones can still be opened");
        // Another site on the list changes nothing here; a private tab is offered nothing.
        let other = BTreeSet::from(["ads.example".to_owned()]);
        assert_eq!(
            allow_choice(&other, &t),
            AllowChoice::Offer("news.example".to_owned())
        );
        assert_eq!(
            allow_choice(&allowed, &tab_with(1, true)),
            AllowChoice::Nothing
        );
    }
}
