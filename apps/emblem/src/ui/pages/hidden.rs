//! The hidden-items page (`emblem://hidden`, ⇧⌘U): what the person hid on sites (the Curtain), by
//! site, with a **Remove** control for each. A site is listed with the things hidden there newest
//! last (the order they were made in); the site of the tab the person was on comes first. Each row
//! shows the words of the element first (`shown_label`: the label the picker made is the tag and
//! a few words; the words lead, cut at a word with an ellipsis when the picker cut them, and the
//! tag follows them, dim), the selector in small type, and the date it was hidden. A page with
//! nothing hidden says so.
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

/// What the page says with nothing hidden (macOS copy; see `empty_text` for OS-aware wording).
pub const EMPTY: &str =
    "Nothing is hidden. Press \u{21e7}\u{2318}H on a page, then click what you want to hide.";

/// What the page says with nothing hidden on macOS (`pc == false`) or Windows (`pc == true`,
/// parity `D-20`, `B-01`). When the web engine lacks host style sheets (`sheets_missing`), says so
/// instead of offering a shortcut that would be refused.
pub const fn empty_text(sheets_missing: bool, pc: bool) -> &'static str {
    let copy = crate::ui::os_copy::for_pc(pc);
    if sheets_missing {
        copy.hidden_unavailable
    } else {
        copy.hidden_empty
    }
}

/// How many characters of an element's words the picker keeps in a label (`MAX_LABEL` of
/// `emblem-web-wk`'s picker script): words of exactly this length were most likely cut.
const PICKED_WORDS_CHARS: usize = 40;

/// The longest tag name read off the front of a label; a longer first word is words, not a tag.
const MAX_TAG_CHARS: usize = 24;

/// A label as a row shows it: the element's words first, then (dim) its tag.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShownLabel {
    /// What the person read on the page; an ellipsis ends it where the picker cut it.
    pub words: String,
    /// The element's tag name (`p`, `div`), when the label starts with one and has words after it.
    pub tag: Option<String>,
}

/// Is `word` an element's tag name as the picker writes it (`localName`: lower case, a letter
/// first, then letters, digits or `-` for a custom element)?
fn is_tag(word: &str) -> bool {
    let mut chars = word.chars();
    chars.next().is_some_and(|c| c.is_ascii_lowercase())
        && word.chars().count() <= MAX_TAG_CHARS
        && chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

/// What a row shows for `label` (the picker's "tag words", or the selector when it is empty): the
/// words first and the tag apart, so a row never begins with `p` or `div`. Words the picker cut
/// (`PICKED_WORDS_CHARS` long) lose the half word at the end and get an ellipsis. A label with no
/// tag in front (one typed by a test, an old list) is shown as it is.
pub fn shown_label(label: &str, selector: &str) -> ShownLabel {
    let label = label.trim();
    if label.is_empty() {
        return ShownLabel {
            words: selector.to_owned(),
            tag: None,
        };
    }
    let (tag, words) = match label.split_once(' ') {
        Some((first, rest)) if is_tag(first) && !rest.trim().is_empty() => {
            (Some(first.to_owned()), rest.trim())
        }
        _ => (None, label),
    };
    let words = if tag.is_some() && words.chars().count() >= PICKED_WORDS_CHARS {
        // Cut mid-word by the picker: back to the last whole word (when one is there), and say so.
        let whole = words
            .rsplit_once(' ')
            .map_or(words, |(kept, _)| kept)
            .trim_end_matches([',', ';', ':', '-', ' ']);
        format!("{whole}\u{2026}")
    } else {
        words.to_owned()
    };
    ShownLabel { words, tag }
}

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
            crate::platform::sys::trampoline::guard(|| {
                with_browser(&browser, cx, |b, cx| b.ui("curtain.remove", params, cx));
            });
        })
        .child("Remove")
        .into_any_element()
}

/// The page for `state`.
pub fn page(state: &BrowserState, theme: Theme, browser: &Entity<Browser>) -> AnyElement {
    let tz = crate::platform::sys::time_zone::utc_offset_min();
    let groups = groups(state, SystemClock.now(), tz);
    let mut list = div().flex().flex_col().w_full().gap(px(14.));
    if groups.is_empty() {
        list = list.child(
            div()
                .py(px(24.))
                .text_size(px(13.))
                .text_color(theme.ink_dim)
                .child(empty_text(
                    state.sheets_missing,
                    crate::ui::os_copy::IS_WINDOWS,
                )),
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
                            .child({
                                let shown = shown_label(&r.label, &r.selector);
                                div()
                                    .flex()
                                    .items_baseline()
                                    .gap(px(6.))
                                    .min_w_0()
                                    .child(
                                        div()
                                            .min_w_0()
                                            .text_size(px(13.))
                                            .text_color(theme.ink)
                                            .truncate()
                                            .child(shown.words),
                                    )
                                    .children(shown.tag.map(|tag| {
                                        div()
                                            .flex_none()
                                            .text_size(px(11.))
                                            .text_color(theme.ink_dim)
                                            .child(tag)
                                    }))
                            })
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

    /// QA: rows began with the tag name and were cut mid-word ("p The stories of the day, in a
    /// page that l").
    #[test]
    fn a_row_shows_the_words_first_and_the_tag_apart() {
        let shown = shown_label("p The stories of the day, in a page that l", "#lede");
        assert_eq!(
            shown.words,
            "The stories of the day, in a page that\u{2026}"
        );
        assert_eq!(shown.tag.as_deref(), Some("p"));
        assert!(!shown.words.starts_with("p "));
        // Words the picker did not cut are shown whole, with no ellipsis.
        let short = shown_label("div Sign up", "#s");
        assert_eq!(short.words, "Sign up");
        assert_eq!(short.tag.as_deref(), Some("div"));
        // A custom element's tag, and a cut that ends after a comma.
        let custom = shown_label("my-card Breaking news, weather, sport, and, more", ".c");
        assert_eq!(custom.tag.as_deref(), Some("my-card"));
        assert_eq!(custom.words, "Breaking news, weather, sport, and\u{2026}");
        // A tag with no words: the tag is what there is to read. No label: the selector.
        assert_eq!(
            shown_label("img", "#logo"),
            ShownLabel {
                words: "img".to_owned(),
                tag: None
            }
        );
        assert_eq!(shown_label("", "#c").words, "#c");
        // A label that does not start with a tag is shown as it is.
        assert_eq!(shown_label("Sign up now", "#s").words, "Sign up now");
        assert_eq!(shown_label("Sign up now", "#s").tag, None);
        // One long word, cut: nothing to go back to, so the ellipsis follows it.
        let word = format!("span {}", "x".repeat(PICKED_WORDS_CHARS));
        let one = shown_label(&word, "#w");
        assert_eq!(
            one.words,
            format!("{}\u{2026}", "x".repeat(PICKED_WORDS_CHARS))
        );
    }

    /// The length the page reads as "cut" is the picker's own (on top of the behaviour above).
    #[test]
    fn the_cut_length_is_the_pickers() {
        const PICKER: &str = include_str!("../../../../../crates/emblem-web-wk/src/curtain.rs");
        assert!(PICKER.contains(&format!("MAX_LABEL = {PICKED_WORDS_CHARS},")));
    }

    #[test]
    fn an_empty_list_has_no_groups_and_says_so() {
        let state = BrowserState::default();
        assert!(groups(&state, Millis(0), 0).is_empty());
        assert!(EMPTY.contains("Nothing is hidden"));
        assert!(EMPTY.contains('\u{21e7}'));
        assert_eq!(empty_text(false, false), EMPTY);
        assert!(empty_text(false, true).contains("Ctrl+Shift+H"));
        assert!(!empty_text(false, true).contains('\u{2318}'));
        assert!(empty_text(true, false).contains("macOS"));
        assert!(empty_text(true, true).contains("Windows"));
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
