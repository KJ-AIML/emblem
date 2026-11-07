//! Blocked pop-ups (inv #9): what a page tried to open without a click or a key first
//! (`Tab::blocked`).
//!
//! - `badge`: beside a tab's title in the tab row, "⧉ N" when its page has blocked pop-ups.
//! - `bar`: for the selected tab only, a strip under the toolbar (in the window's chrome, so no
//!   page covers it): the newest `SHOWN` entries, each with **Open** (`popup.open`), and
//!   **Always allow <site>** (`popup.allowSite`), which a private tab does not offer (R4).
//!
//! Everything goes through `Browser::ui`.

use emblem_domain::{BrowserState, Tab, popups};
use gpui::{AnyElement, App, Entity, MouseButton, div, prelude::*, px};
use serde_json::{Value, json};

use crate::app::{Browser, with_browser};
use crate::ui::theme::Theme;

/// How many entries the bar shows; the rest are counted ("+3 more").
pub const SHOWN: usize = 3;

/// The entries the bar shows for `tab`, newest first: (index in `Tab::blocked`, label). The
/// label is the host (or "a blank page").
pub fn entries(tab: &Tab) -> Vec<(usize, String)> {
    tab.blocked
        .iter()
        .enumerate()
        .rev()
        .take(SHOWN)
        .map(|(i, p)| {
            let label = p
                .url
                .as_ref()
                .and_then(|u| u.host_str().map(str::to_owned))
                .unwrap_or_else(|| "a blank page".to_owned());
            (i, label)
        })
        .collect()
}

/// The site **Always allow** names for `tab`; `None` for a private tab (R4) or a page with no
/// site, so the bar does not offer it.
pub fn allow_site(tab: &Tab) -> Option<String> {
    if tab.private {
        return None;
    }
    tab.url.as_ref().and_then(popups::site_of)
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
        .bg(theme.chrome)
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
    for (index, label) in shown {
        let key = u64::try_from(index).unwrap_or(u64::MAX);
        row = row
            .child(div().flex_none().text_color(theme.ink_dim).child(label))
            .child(button(
                ("popup-open", key),
                "Open".to_owned(),
                theme,
                browser,
                "popup.open",
                json!({ "tab": id, "index": index }),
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
    if let Some(site) = allow_site(tab) {
        row = row.child(button(
            ("popup-allow", id),
            format!("Always allow {site}"),
            theme,
            browser,
            "popup.allowSite",
            json!({ "tab": id }),
        ));
    }
    Some(row.into_any_element())
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::BlockedPopup;
    use emblem_primitives::{Millis, SiteUrl, TabId};

    fn tab_with(n: usize, private: bool) -> Tab {
        let mut t = Tab::new(TabId(1), Millis(0));
        t.url = Some(SiteUrl::parse("https://www.news.example/a").unwrap());
        t.private = private;
        for i in 0..n {
            t.blocked.push(BlockedPopup {
                url: Some(SiteUrl::parse(&format!("https://ads{i}.example/")).unwrap()),
            });
        }
        t.blocked.push(BlockedPopup { url: None });
        t
    }

    #[test]
    fn the_bar_shows_the_newest_entries_first() {
        let t = tab_with(4, false);
        assert_eq!(
            entries(&t),
            [
                (4, "a blank page".to_owned()),
                (3, "ads3.example".to_owned()),
                (2, "ads2.example".to_owned()),
            ]
        );
    }

    #[test]
    fn always_allow_names_the_site_but_never_for_a_private_tab() {
        assert_eq!(
            allow_site(&tab_with(1, false)),
            Some("news.example".to_owned())
        );
        assert_eq!(allow_site(&tab_with(1, true)), None);
    }
}
