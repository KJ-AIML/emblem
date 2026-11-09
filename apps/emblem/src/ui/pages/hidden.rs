//! The hidden-items page (`emblem://hidden`, ⇧⌘U): what the person hid on sites (the Curtain), by
//! site, with a **Remove** control for each. A site is listed with the things hidden there newest
//! last (the order they were made in); the site of the tab the person was on comes first. Each row
//! shows the label (the tag and a few words of the element, plain text), the selector in small
//! type, and the date it was hidden. A page with nothing hidden says so.
//!
//! Only the person's own list is here: what a private or bench tab hid for itself lives in that
//! tab and is never listed (R4). The page only draws `BrowserState::curtain`; **Remove** is
//! `curtain.remove {host, index, selector}`, which carries the selector so a list that moved (the
//! same item removed in another window) removes nothing and says so. There is no hover outline of
//! the element: the page it would outline is in another tab, hidden behind this one.

use emblem_domain::BrowserState;
use emblem_domain::curtain::HiddenRule;
use emblem_primitives::{Clock, Millis};
use gpui::{AnyElement, App, Entity, FontWeight, MouseButton, div, prelude::*, px};
use serde_json::json;

use crate::app::{Browser, with_browser};
use crate::ui::pages::history::day_label;
use crate::ui::theme::Theme;
use crate::wiring::SystemClock;

/// What the page says with nothing hidden.
pub const EMPTY: &str =
    "Nothing is hidden. Press \u{21e7}\u{2318}H on a page, then click what you want to hide.";

/// One hidden item as the page draws it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub host: String,
    /// Where it is in the site's list: what `curtain.remove` names.
    pub index: usize,
    pub selector: String,
    pub label: String,
    /// "Today", "Yesterday" or a date.
    pub when: String,
}

/// One site and what is hidden on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Group {
    pub host: String,
    pub rows: Vec<Row>,
}

/// The site of the tab the person was on before this page: the web page used last. Its group goes
/// first.
fn current_host(state: &BrowserState) -> Option<String> {
    state
        .strip
        .tabs
        .iter()
        .filter(|t| t.url.as_ref().is_some_and(|u| !u.is_internal()))
        .filter_map(|t| {
            t.url
                .as_ref()
                .and_then(emblem_domain::curtain::host_of)
                .map(|h| (t.last_used, h))
        })
        .max_by_key(|(used, _)| *used)
        .map(|(_, host)| host)
}

fn row(host: &str, index: usize, rule: &HiddenRule, today: i64, tz_offset_min: i32) -> Row {
    let local_ms = i64::try_from(rule.at.0)
        .unwrap_or(i64::MAX)
        .saturating_add(i64::from(tz_offset_min).saturating_mul(60_000));
    Row {
        host: host.to_owned(),
        index,
        selector: rule.selector.clone(),
        label: rule.label.clone(),
        when: day_label(local_ms.div_euclid(86_400_000), today),
    }
}

/// The groups of `state`'s list: the site of the page the person was on first, then the others in
/// order. `now` and `tz_offset_min` say what "today" is.
pub fn groups(state: &BrowserState, now: Millis, tz_offset_min: i32) -> Vec<Group> {
    let today_ms = i64::try_from(now.0)
        .unwrap_or(i64::MAX)
        .saturating_add(i64::from(tz_offset_min).saturating_mul(60_000));
    let today = today_ms.div_euclid(86_400_000);
    let mut groups: Vec<Group> = state
        .curtain
        .hosts()
        .map(|(host, rules)| Group {
            host: host.to_owned(),
            rows: rules
                .iter()
                .enumerate()
                .map(|(i, r)| row(host, i, r, today, tz_offset_min))
                .collect(),
        })
        .collect();
    if let Some(first) = current_host(state)
        && let Some(at) = groups.iter().position(|g| g.host == first)
    {
        let group = groups.remove(at);
        groups.insert(0, group);
    }
    groups
}

/// The params of `curtain.remove` for `row`.
pub fn remove_params(row: &Row) -> serde_json::Value {
    json!({ "host": row.host, "index": row.index, "selector": row.selector })
}

fn remove_button(
    key: (&'static str, u64),
    row: Row,
    theme: Theme,
    browser: &Entity<Browser>,
) -> AnyElement {
    let browser = browser.clone();
    div()
        .id(key)
        .flex_none()
        .px(px(8.))
        .py(px(2.))
        .rounded(px(5.))
        .border_1()
        .border_color(theme.rule)
        .text_size(px(12.))
        .hover(|s| s.bg(theme.tab_hover))
        .on_mouse_up(MouseButton::Left, move |_, _, cx: &mut App| {
            let params = remove_params(&row);
            emblem_sys_mac::trampoline::guard(|| {
                with_browser(&browser, cx, |b, cx| b.ui("curtain.remove", params, cx));
            });
        })
        .child("Remove")
        .into_any_element()
}

/// The page for `state`.
pub fn page(state: &BrowserState, theme: Theme, browser: &Entity<Browser>) -> AnyElement {
    let tz = emblem_sys_mac::time_zone::utc_offset_min();
    let groups = groups(state, SystemClock.now(), tz);
    let mut list = div().flex().flex_col().w_full().gap(px(14.));
    if groups.is_empty() {
        list = list.child(
            div()
                .py(px(24.))
                .text_size(px(13.))
                .text_color(theme.ink_dim)
                .child(EMPTY),
        );
    }
    let mut key = 0_u64;
    for group in groups {
        let mut section = div().flex().flex_col().w_full().child(
            div()
                .pb(px(4.))
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.ink)
                .child(group.host.clone()),
        );
        for r in group.rows {
            key = key.saturating_add(1);
            section = section.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .py(px(8.))
                    .border_b_1()
                    .border_color(theme.rule)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .text_size(px(13.))
                                    .text_color(theme.ink)
                                    .truncate()
                                    .child(if r.label.is_empty() {
                                        r.selector.clone()
                                    } else {
                                        r.label.clone()
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(11.))
                                    .text_color(theme.ink_dim)
                                    .truncate()
                                    .child(format!("{}  \u{b7}  {}", r.selector, r.when)),
                            ),
                    )
                    .child(remove_button(("hidden-remove", key), r, theme, browser)),
            );
        }
        list = list.child(section);
    }
    div()
        .id("hidden-page")
        .size_full()
        .overflow_y_scroll()
        .bg(theme.page)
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
                .child(
                    div()
                        .pb(px(12.))
                        .text_size(px(22.))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.ink)
                        .child("Hidden"),
                )
                .child(list),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_domain::{Event, Tab};
    use emblem_primitives::{SiteUrl, TabId};

    fn rule(selector: &str, label: &str, at: u64) -> HiddenRule {
        HiddenRule {
            selector: selector.to_owned(),
            label: label.to_owned(),
            at: Millis(at),
        }
    }

    fn open(state: &mut BrowserState, id: u64, url: &str, used: u64) {
        let mut tab = Tab::new(TabId(id), Millis(0));
        tab.url = SiteUrl::parse(url).ok();
        tab.last_used = Millis(used);
        state.apply(&Event::TabOpened(tab));
    }

    #[test]
    fn an_empty_list_has_no_groups_and_says_so() {
        let state = BrowserState::default();
        assert!(groups(&state, Millis(0), 0).is_empty());
        assert!(EMPTY.contains("Nothing is hidden"));
        assert!(EMPTY.contains('\u{21e7}'));
    }

    #[test]
    fn sites_are_listed_in_order_with_the_page_the_person_was_on_first() {
        let mut state = BrowserState::default();
        state
            .curtain
            .set_host("a.test", vec![rule("#a", "div A", 1)]);
        state.curtain.set_host(
            "b.test",
            vec![rule("#b1", "div B1", 2), rule(".b2", "p B2", 3)],
        );
        state.curtain.set_host("c.test", vec![rule("#c", "", 4)]);
        // No tab: the order of the list.
        let hosts = |s: &BrowserState| {
            groups(s, Millis(10), 0)
                .into_iter()
                .map(|g| g.host)
                .collect::<Vec<_>>()
        };
        assert_eq!(hosts(&state), ["a.test", "b.test", "c.test"]);
        // The web page used last goes first; an internal page does not count.
        open(&mut state, 1, "https://a.test/", 5);
        open(&mut state, 2, "https://c.test/x", 9);
        open(&mut state, 3, "emblem://hidden", 20);
        assert_eq!(hosts(&state), ["c.test", "a.test", "b.test"]);
    }

    #[test]
    fn a_row_carries_what_remove_needs_and_a_date() {
        let mut state = BrowserState::default();
        state.curtain.set_host(
            "b.test",
            vec![
                rule("#b1", "div B1", 86_400_000 + 5),
                rule(".b2", "p B2", 3 * 86_400_000),
            ],
        );
        let all = groups(&state, Millis(3 * 86_400_000 + 1), 0);
        let rows = &all[0].rows;
        assert_eq!((rows[0].index, rows[1].index), (0, 1));
        assert_eq!(rows[1].when, "Today");
        // Two days before "today": a date, not a name.
        assert!(rows[0].when.contains("1970"), "{}", rows[0].when);
        assert_eq!(
            remove_params(&rows[1]),
            json!({ "host": "b.test", "index": 1, "selector": ".b2" })
        );
        // The same list on a clock a day ahead names yesterday.
        let later = groups(&state, Millis(4 * 86_400_000), 0);
        assert_eq!(later[0].rows[1].when, "Yesterday");
    }

    #[test]
    fn what_a_private_tab_hid_is_not_listed() {
        let mut state = BrowserState::default();
        let mut tab = Tab::new(TabId(1), Millis(0));
        tab.url = SiteUrl::parse("https://p.test/").ok();
        tab.private = true;
        state.apply(&Event::TabOpened(tab));
        state.apply(&Event::HiddenAdded {
            tab: TabId(1),
            host: "p.test".to_owned(),
            rule: rule("#private-marker", "div private-marker", 1),
        });
        assert!(groups(&state, Millis(5), 0).is_empty());
    }
}
