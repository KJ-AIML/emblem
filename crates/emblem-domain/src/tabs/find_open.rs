//! Search Tabs (⌘K, P3e): the open tabs of a strip that match what is typed.
//!
//! Search's summon (`Browser.swift` `openPages(matching:)`): this space's tabs but the selected one
//! and the blank ones, those whose label or pretty address holds what was typed (any case, the
//! typed text trimmed), the most recently used first. Emblem breaks a tie by the strip's order and
//! keeps at most `cap` (the field asks for 8, typing or not; Search shows 6, then 3).

use emblem_primitives::{SiteUrl, TabId};

use super::{Strip, Tab};

/// The most characters of an address that is not a web page's that `pretty_address` looks at: an
/// address can be 2 MiB long, and the field matches every tab on every key.
const PRETTY_MAX_CHARS: usize = 2_048;

/// An address as the address pill shows it at rest (P6): for an `http` or `https` page the host
/// without a leading `www.` (a host that is only `www.` stays whole), with the port when it is not
/// the scheme's own (`127.0.0.1:8080`); for anything else (`emblem://`, `about:`, `file:`) the
/// address without credentials, at most `PRETTY_MAX_CHARS` characters of it. The host is the URL's
/// own: an internationalised name stays in its `xn--` form.
pub fn pretty_address(url: &SiteUrl) -> String {
    match pretty_host(url) {
        Some(host) => host,
        None => url
            .display_without_credentials()
            .chars()
            .take(PRETTY_MAX_CHARS)
            .collect(),
    }
}

/// The host part of `pretty_address`: `None` for an address that is not an `http` or `https`
/// page's, or has no host.
pub fn pretty_host(url: &SiteUrl) -> Option<String> {
    let secure = url.scheme() == "https";
    if !secure && url.scheme() != "http" {
        return None;
    }
    let host = url.host_str()?;
    let host = host
        .strip_prefix("www.")
        .filter(|rest| !rest.is_empty())
        .unwrap_or(host);
    let default = if secure { 443 } else { 80 };
    Some(match url.port_or_known_default() {
        Some(port) if port != default => format!("{host}:{port}"),
        _ => host.to_owned(),
    })
}

/// Does `tab` hold `needle` (already trimmed and lower-cased, not empty) in its label or its pretty
/// address?
fn holds(tab: &Tab, needle: &str) -> bool {
    tab.label().to_lowercase().contains(needle)
        || tab
            .url
            .as_ref()
            .is_some_and(|url| pretty_address(url).to_lowercase().contains(needle))
}

/// The tabs of `strip` that match `query`, at most `cap`, most recently used first (ties in strip
/// order): every tab but the selected one and blank ones (`Tab::is_blank`), whose label
/// (`Tab::label`: a renamed tab is found by its name) or pretty address (`pretty_address`) holds
/// `query`, trimmed, in any case. An empty query matches every one of them.
///
/// The strip is what the caller may see: the engine hands a script on a real world a strip without
/// the private tabs (R4).
pub fn find_open(strip: &Strip, query: &str, cap: usize) -> Vec<TabId> {
    let needle = query.trim().to_lowercase();
    let mut hits: Vec<(usize, &Tab)> = strip
        .tabs
        .iter()
        .enumerate()
        .filter(|(_, t)| Some(t.id) != strip.selected && !t.is_blank())
        .filter(|(_, t)| needle.is_empty() || holds(t, &needle))
        .collect();
    hits.sort_by(|(ia, a), (ib, b)| b.last_used.cmp(&a.last_used).then_with(|| ia.cmp(ib)));
    hits.into_iter().take(cap).map(|(_, t)| t.id).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::Life;
    use crate::tabs::fixtures::{strip, tab, url};

    /// A tab with a page: `id`, used at `used`, with `title` at `address`.
    fn page(id: u64, used: u64, title: &str, address: &str) -> Tab {
        let mut t = tab(id, Life::Background, used);
        t.title = title.to_owned();
        t.url = Some(url(address));
        t
    }

    fn found(s: &Strip, q: &str, cap: usize) -> Vec<u64> {
        find_open(s, q, cap).iter().map(|id| id.0).collect()
    }

    #[test]
    fn the_selected_tab_and_blank_tabs_are_left_out() {
        let blank = tab(3, Life::Record, 99);
        let s = strip(
            vec![
                page(1, 10, "One", "https://one.example/"),
                page(2, 20, "Two", "https://two.example/"),
                blank,
            ],
            Some(1),
        );
        assert_eq!(found(&s, "", 8), [2]);
        // A crashed or sleeping tab with no address is not blank: it is offered (by its label).
        let mut asleep = tab(4, Life::Sleeping, 5);
        asleep.title = "Asleep".to_owned();
        let s = strip(
            vec![page(1, 10, "One", "https://one.example/"), asleep],
            Some(1),
        );
        assert_eq!(found(&s, "asleep", 8), [4]);
    }

    #[test]
    fn the_label_is_matched_so_a_renamed_tab_is_found_by_its_name() {
        let mut named = page(2, 20, "Inbox (3)", "https://mail.example/");
        named.name = Some("Work mail".to_owned());
        let s = strip(
            vec![page(1, 10, "One", "https://one.example/"), named],
            Some(1),
        );
        assert_eq!(found(&s, "work", 8), [2]);
        // The title it wears under the name is not what the window calls it.
        assert_eq!(found(&s, "inbox", 8), Vec::<u64>::new());
    }

    #[test]
    fn the_pretty_address_is_matched_not_the_whole_address() {
        let s = strip(
            vec![
                page(1, 10, "Sel", "https://sel.example/"),
                page(2, 20, "Docs", "https://www.docs.example/guide?q=secret"),
                page(3, 30, "Local", "http://127.0.0.1:8080/a"),
            ],
            Some(1),
        );
        assert_eq!(found(&s, "docs.example", 8), [2]);
        assert_eq!(found(&s, "127.0.0.1:8080", 8), [3]);
        // The path, the query and the `www.` are not in the pretty address.
        assert_eq!(found(&s, "guide", 8), Vec::<u64>::new());
        assert_eq!(found(&s, "secret", 8), Vec::<u64>::new());
        assert_eq!(found(&s, "www.", 8), Vec::<u64>::new());
        assert_eq!(
            pretty_address(&url("emblem://settings")),
            "emblem://settings"
        );
        assert_eq!(
            pretty_address(&url("https://u:p@www.a.example:8443/x")),
            "a.example:8443"
        );
    }

    #[test]
    fn any_case_and_the_query_trimmed() {
        let s = strip(
            vec![
                page(1, 10, "Sel", "https://sel.example/"),
                page(2, 20, "Rust Docs", "https://rust.example/"),
            ],
            Some(1),
        );
        assert_eq!(found(&s, "  rUsT dO  ", 8), [2]);
        assert_eq!(found(&s, "RUST.EXAMPLE", 8), [2]);
    }

    #[test]
    fn newest_first_ties_in_strip_order_and_at_most_cap() {
        let s = strip(
            vec![
                page(1, 50, "Sel", "https://sel.example/"),
                page(2, 10, "Old", "https://a.example/"),
                page(3, 30, "Mid one", "https://b.example/"),
                page(4, 40, "New", "https://c.example/"),
                page(5, 30, "Mid two", "https://d.example/"),
            ],
            Some(1),
        );
        assert_eq!(found(&s, "", 8), [4, 3, 5, 2]);
        assert_eq!(found(&s, "", 2), [4, 3]);
        assert_eq!(found(&s, "", 0), Vec::<u64>::new());
        assert_eq!(found(&s, "nothing like it", 8), Vec::<u64>::new());
        // No tab selected: every page is offered.
        let mut none = s.clone();
        none.selected = None;
        assert_eq!(found(&none, "", 8), [1, 4, 3, 5, 2]);
    }
}
