//! Internal pages (`emblem://…`): tabs that the window draws itself instead of a web view.
//!
//! `SiteUrl::parse` takes an `emblem:` URL only with one of the pages' hosts. This module reads
//! which page a URL is (`InternalPage::from_url`) and writes a page's URL (`InternalPage::url`).
//! A tab whose URL is one of the seven pages (`is_drawn`) has `Life::Internal`: it never gets a web
//! view, and the lifecycle never wakes it or puts it to sleep (R1). The eighth, the reader, is the
//! exception: it is a web view of static HTML (`reader`), a tab with a view like any other.

use emblem_primitives::{SiteUrl, TabId};
use serde::{Deserialize, Serialize};

/// One internal page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InternalPage {
    /// `emblem://history`
    History,
    /// `emblem://bookmarks`
    Bookmarks,
    /// `emblem://downloads`
    Downloads,
    /// `emblem://settings`
    Settings,
    /// `emblem://hidden`: what the person hid on sites (the Curtain), with a way to bring it back.
    Hidden,
    /// `emblem://passwords`: the saved sign-ins (P4). With the `passwords` flag off it shows only
    /// the switch and one line.
    Passwords,
    /// `emblem://welcome`: the first-run page (three short screens: tab position, Spaces and an
    /// accent, bookmark import). Shown once to a new profile, and from Emblem > Welcome….
    Welcome,
    /// `emblem://reader?tab=N`: the reading view of tab `N`. Unlike the pages above it is
    /// not drawn by the window: it is a web view of static HTML (JavaScript off, a data store of
    /// its own), a tab with a view like any other. Tab ids belong to one run, so a session does
    /// not keep it.
    Reader { tab: TabId },
}

impl InternalPage {
    /// The page `url` is, if it is one: `emblem://<host>` with an empty path (or `/`) for the
    /// drawn pages, whatever the query; `emblem://reader?tab=N` with `N` a tab id for the reader.
    /// `None` for anything else: a web page, a sub-path, a reader without its tab.
    pub fn from_url(url: &SiteUrl) -> Option<InternalPage> {
        if !url.is_internal() {
            return None;
        }
        let text = url.as_str().strip_prefix("emblem://")?;
        let text = text.split_once('#').map_or(text, |(before, _)| before);
        let (rest, query) = text.split_once('?').unwrap_or((text, ""));
        let host = rest.strip_suffix('/').unwrap_or(rest);
        match host {
            "history" => Some(InternalPage::History),
            "bookmarks" => Some(InternalPage::Bookmarks),
            "downloads" => Some(InternalPage::Downloads),
            "settings" => Some(InternalPage::Settings),
            "hidden" => Some(InternalPage::Hidden),
            "passwords" => Some(InternalPage::Passwords),
            "welcome" => Some(InternalPage::Welcome),
            "reader" => query
                .split('&')
                .find_map(|pair| pair.strip_prefix("tab="))
                .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
                .and_then(|n| n.parse::<u64>().ok())
                .map(|n| InternalPage::Reader { tab: TabId(n) }),
            _ => None,
        }
    }

    /// The page's URL: `emblem://history`, ..., `emblem://reader?tab=N`.
    ///
    /// `None` is never the answer for these fixed texts (the unit tests parse each one); it is an
    /// `Option` because `SiteUrl` can only be made by parsing, and nothing here may panic.
    pub fn url(&self) -> Option<SiteUrl> {
        let text = match self {
            InternalPage::Reader { tab } => format!("emblem://reader?tab={}", tab.0),
            other => format!("emblem://{}", other.host()),
        };
        SiteUrl::parse(&text).ok()
    }

    /// Does the window draw this page itself (`Life::Internal`, no web view)? Every page but the
    /// reader, which is a web view.
    pub fn is_drawn(&self) -> bool {
        !matches!(self, InternalPage::Reader { .. })
    }

    /// The host of the page's URL.
    pub fn host(&self) -> &'static str {
        match self {
            InternalPage::History => "history",
            InternalPage::Bookmarks => "bookmarks",
            InternalPage::Downloads => "downloads",
            InternalPage::Settings => "settings",
            InternalPage::Hidden => "hidden",
            InternalPage::Passwords => "passwords",
            InternalPage::Welcome => "welcome",
            InternalPage::Reader { .. } => "reader",
        }
    }

    /// The tab's title while it shows this page.
    pub fn title(&self) -> &'static str {
        match self {
            InternalPage::History => "History",
            InternalPage::Bookmarks => "Bookmarks",
            InternalPage::Downloads => "Downloads",
            InternalPage::Settings => "Settings",
            InternalPage::Hidden => "Hidden",
            InternalPage::Passwords => "Passwords",
            InternalPage::Welcome => "Welcome",
            InternalPage::Reader { .. } => "Reader",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::{SiteUrl, TabId};

    fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    const PAGES: [InternalPage; 8] = [
        InternalPage::History,
        InternalPage::Bookmarks,
        InternalPage::Downloads,
        InternalPage::Settings,
        InternalPage::Hidden,
        InternalPage::Passwords,
        InternalPage::Welcome,
        InternalPage::Reader { tab: TabId(7) },
    ];

    #[test]
    fn each_page_round_trips_its_url() {
        let texts: Vec<String> = PAGES
            .iter()
            .map(|p| p.url().unwrap().as_str().to_owned())
            .collect();
        assert_eq!(
            texts,
            [
                "emblem://history",
                "emblem://bookmarks",
                "emblem://downloads",
                "emblem://settings",
                "emblem://hidden",
                "emblem://passwords",
                "emblem://welcome",
                "emblem://reader?tab=7",
            ]
        );
        for page in PAGES {
            let u = page.url().unwrap();
            assert!(u.is_internal());
            assert_eq!(InternalPage::from_url(&u), Some(page), "{page:?}");
        }
    }

    #[test]
    fn from_url_reads_only_pages() {
        assert_eq!(
            InternalPage::from_url(&url("emblem://history/")),
            Some(InternalPage::History)
        );
        assert_eq!(
            InternalPage::from_url(&url("EMBLEM://Settings")),
            Some(InternalPage::Settings)
        );
        assert_eq!(
            InternalPage::from_url(&url("emblem://hidden/")),
            Some(InternalPage::Hidden)
        );
        for s in [
            // The reader needs the tab it reads.
            "emblem://reader",
            "emblem://reader?tab=",
            "emblem://reader?tab=x",
            "emblem://reader?tab=-1",
            // No sub-pages.
            "emblem://history/today",
            // Web pages are not internal pages.
            "https://history/",
            "https://example.com/",
            "about:blank",
        ] {
            assert_eq!(InternalPage::from_url(&url(s)), None, "{s}");
        }
    }

    #[test]
    fn only_the_reader_is_not_drawn_by_the_window() {
        // The reader is a web view showing static HTML; the five pages are the window's own.
        let drawn: Vec<bool> = PAGES.iter().map(|p| p.is_drawn()).collect();
        assert_eq!(drawn, [true, true, true, true, true, true, true, false]);
    }

    #[test]
    fn welcome_page_has_name_title_and_parses() {
        let page = InternalPage::Welcome;
        assert_eq!(page.host(), "welcome");
        assert_eq!(page.title(), "Welcome");
        assert!(page.is_drawn());
        let u = page.url().unwrap();
        assert_eq!(u.as_str(), "emblem://welcome");
        assert_eq!(InternalPage::from_url(&u), Some(InternalPage::Welcome));
        assert_eq!(
            InternalPage::from_url(&url("EMBLEM://Welcome/")),
            Some(InternalPage::Welcome)
        );
        assert_eq!(InternalPage::from_url(&url("emblem://welcome/2")), None);
    }

    #[test]
    fn every_page_has_a_title() {
        let titles: Vec<&str> = PAGES.iter().map(|p| p.title()).collect();
        assert_eq!(
            titles,
            [
                "History",
                "Bookmarks",
                "Downloads",
                "Settings",
                "Hidden",
                "Passwords",
                "Welcome",
                "Reader"
            ]
        );
    }
}
