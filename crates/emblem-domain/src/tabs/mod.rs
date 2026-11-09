//! Tabs: what one tab is (`Tab`, `Life`, `Hold`), how the row of them is ordered and selected
//! (`strip`), and which of them keep a live web view (`lifecycle`, R1).

pub mod lifecycle;
pub mod strip;

use emblem_primitives::{Millis, SiteUrl, SurfaceId, TabId};
use serde::{Deserialize, Serialize};

use crate::Persistence;
use crate::dialogs::Dialog;
use crate::popups::BlockedPopup;

pub use lifecycle::{Pressure, Transition, on_select, tick};
pub use strip::{ClosedTab, Strip};

/// Who opened a tab.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TabOrigin {
    /// The person did.
    User,
    /// A script through `emblem-bench`.
    Bench,
}

/// Where a tab is in its life. Every tab is in exactly one state (R1), and only `Active` and
/// `Background` have a web view. A tab whose URL is `emblem://…` is `Internal`, and only it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Life {
    /// Restored and never opened: a URL and a title, no web view.
    Record,
    /// On screen, with a web view. At most one tab, the selected one.
    Active,
    /// Off screen, with a web view that the web engine throttles.
    Background,
    /// Asleep: a snapshot and the engine's session state, no web view.
    Sleeping,
    /// The page's process died. `auto_reloaded` is true once the one automatic reload (R5) has
    /// been spent.
    Crashed { auto_reloaded: bool },
    /// An internal page (`emblem://…`, `InternalPage`), which the window draws. It never has a
    /// web view: the lifecycle never wakes it or puts it to sleep, selected or not.
    Internal,
}

impl Life {
    /// Does a tab in this state have a web view?
    pub fn has_view(self) -> bool {
        matches!(self, Life::Active | Life::Background)
    }

    /// The life of a tab at `url` that has no web view and is not asleep or crashed: a new,
    /// restored or reopened tab. `Internal` for an internal page, `Record` for anything else.
    pub fn dormant(url: Option<&SiteUrl>) -> Life {
        if url.is_some_and(SiteUrl::is_internal) {
            Life::Internal
        } else {
            Life::Record
        }
    }
}

/// Reasons to keep a tab awake that the page or the person set.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Hold {
    /// The page is playing audio (or in a call).
    pub audio: bool,
    /// The page has form text that was not sent.
    pub form_dirty: bool,
    /// The person asked to keep this tab awake.
    pub keep_awake: bool,
}

impl Hold {
    /// Is any hold set?
    pub fn any(self) -> bool {
        self.audio || self.form_dirty || self.keep_awake
    }
}

/// One tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tab {
    pub id: TabId,
    /// `None` for a new tab that has not loaded anything.
    pub url: Option<SiteUrl>,
    pub title: String,
    pub pinned: bool,
    pub origin: TabOrigin,
    /// A private tab keeps nothing on disk (R4).
    pub private: bool,
    pub life: Life,
    /// The web view's surface; `Some` only while `life.has_view()`.
    pub surface: Option<SurfaceId>,
    /// When the tab was last on screen (see `Strip::touch`); the sleep timer counts from here.
    pub last_used: Millis,
    pub hold: Hold,
    /// R5: the one automatic reload after a crash on screen has been spent on this view. Set by
    /// `Event::TabCrashReloaded`, cleared when the tab gets a new view (`Event::TabLife` with a
    /// surface: a person selected it, or it is new). Runtime only: the session does not keep it,
    /// and a restored, new or reopened tab starts with it clear.
    #[serde(default)]
    pub reload_spent: bool,
    /// The page is loading: a navigation, reload, history move or restore was accepted by the web
    /// engine, or the page navigated itself (`WebEvent::Committed`), and `LoadFinished` has not
    /// come yet. `tab.wait` answers at once for a tab that has a view and is not loading, so a
    /// load that ended before the call is not missed. Only a tab with a view is loading. Runtime
    /// only, like `reload_spent`: set and cleared by `Event::TabLoading` (and cleared by a
    /// `TabLife` without a view); the session does not keep it, and a new, restored or reopened
    /// tab starts with it clear.
    #[serde(default)]
    pub loading: bool,
    /// When the engine started the load in flight (`Event::TabLoadBegan`), until the page commits
    /// (`Event::Visited`) or the load ends. A clear of the history after it wins over that load's
    /// visit (`BrowserState::cleared_at`). Runtime only, like `loading`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_began: Option<Millis>,
    /// The pop-ups this tab's pages tried to open without a gesture (inv #9), oldest first, at
    /// most `popups::BLOCKED_CAP`. Runtime only: never in the session, cleared when the tab
    /// navigates (`Event::TabNavigated`) and when it is closed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub blocked: Vec<BlockedPopup>,
    /// The tab whose page opened this one (a pop-up, a ⌘-click, a blocked pop-up opened from
    /// the list); `None` for a tab the person or a script opened. Only such a tab may be closed
    /// by its own page (`window.close()`, `WebEvent::CloseRequested`). Runtime only: the session
    /// does not keep it, and a reopened tab is the person's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub opener: Option<TabId>,
    /// The dialogs waiting on this tab, oldest first, at most `dialogs::DIALOG_CAP` (`dialogs`).
    /// Only the selected tab's first one is shown. Runtime only: never in the session; cleared
    /// when the tab navigates, loses its view or is closed (the web engine answers what a page
    /// waits on then).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dialogs: Vec<Dialog>,
}

impl Tab {
    /// A blank user tab with no web view (`Life::Record`), last used at `last_used`. The fields
    /// are public: set the rest on the value.
    pub fn new(id: TabId, last_used: Millis) -> Tab {
        Tab {
            id,
            url: None,
            title: String::new(),
            pinned: false,
            origin: TabOrigin::User,
            private: false,
            life: Life::Record,
            surface: None,
            last_used,
            hold: Hold::default(),
            reload_spent: false,
            loading: false,
            load_began: None,
            blocked: Vec::new(),
            opener: None,
            dialogs: Vec::new(),
        }
    }

    /// `Never` for a private tab and for a bench tab (R4), else `Always`.
    pub fn persistence(&self) -> Persistence {
        if self.private || self.origin == TabOrigin::Bench {
            Persistence::Never
        } else {
            Persistence::Always
        }
    }

    /// The URL's host, if the tab has a URL with one.
    pub fn host(&self) -> Option<&str> {
        self.url.as_ref().and_then(SiteUrl::host_str)
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;

    /// A user tab with the given id, life and `last_used` (in ms).
    pub fn tab(id: u64, life: Life, last_used: u64) -> Tab {
        let mut t = Tab::new(TabId(id), Millis(last_used));
        t.life = life;
        t.surface = life.has_view().then_some(SurfaceId(id));
        t
    }

    pub fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    /// A strip of the given tabs, in order, with `selected` selected and no other change.
    pub fn strip(tabs: Vec<Tab>, selected: Option<u64>) -> Strip {
        Strip {
            tabs,
            selected: selected.map(TabId),
            closed: Vec::new(),
        }
    }

    /// The ids of the strip's tabs, in order.
    pub fn ids(strip: &Strip) -> Vec<u64> {
        strip.tabs.iter().map(|t| t.id.0).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;

    #[test]
    fn private_and_bench_tabs_never_persist() {
        let user = tab(1, Life::Record, 0);
        assert_eq!(user.persistence(), Persistence::Always);

        let mut private = tab(2, Life::Record, 0);
        private.private = true;
        assert_eq!(private.persistence(), Persistence::Never);

        let mut bench = tab(3, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        assert_eq!(bench.persistence(), Persistence::Never);

        // Both at once, and whatever the life or the hold.
        let mut both = tab(4, Life::Sleeping, 0);
        both.private = true;
        both.origin = TabOrigin::Bench;
        both.pinned = true;
        both.hold.keep_awake = true;
        assert_eq!(both.persistence(), Persistence::Never);
    }

    #[test]
    fn a_tab_round_trips_through_json() {
        let mut t = tab(
            7,
            Life::Crashed {
                auto_reloaded: true,
            },
            1234,
        );
        t.url = Some(url("https://example.com/a?b=1"));
        t.title = "Example".to_owned();
        t.pinned = true;
        t.hold.audio = true;
        t.reload_spent = true;
        t.loading = true;
        let json = serde_json::to_string(&t).unwrap();
        let back: Tab = serde_json::from_str(&json).unwrap();
        assert_eq!(back, t);
    }

    #[test]
    fn a_tab_with_a_bad_scheme_does_not_load() {
        let mut v = serde_json::to_value(tab(1, Life::Record, 0)).unwrap();
        v["url"] = serde_json::Value::String("javascript:alert(1)".to_owned());
        assert!(serde_json::from_value::<Tab>(v).is_err());
    }

    #[test]
    fn life_names_on_the_wire() {
        let names: Vec<String> = [
            Life::Record,
            Life::Active,
            Life::Background,
            Life::Sleeping,
            Life::Crashed {
                auto_reloaded: false,
            },
            Life::Internal,
        ]
        .iter()
        .map(|l| serde_json::to_string(l).unwrap())
        .collect();
        assert_eq!(
            names,
            [
                r#""record""#,
                r#""active""#,
                r#""background""#,
                r#""sleeping""#,
                r#"{"crashed":{"auto_reloaded":false}}"#,
                r#""internal""#,
            ]
        );
    }

    #[test]
    fn a_tab_without_a_view_rests_as_a_record_or_an_internal_page() {
        assert_eq!(Life::dormant(None), Life::Record);
        assert_eq!(
            Life::dormant(Some(&url("https://example.com/"))),
            Life::Record
        );
        assert_eq!(
            Life::dormant(Some(&url("emblem://settings"))),
            Life::Internal
        );
    }

    #[test]
    fn only_active_and_background_have_a_view() {
        assert!(Life::Active.has_view());
        assert!(Life::Background.has_view());
        assert!(!Life::Record.has_view());
        assert!(!Life::Internal.has_view());
        assert!(!Life::Sleeping.has_view());
        assert!(
            !Life::Crashed {
                auto_reloaded: false
            }
            .has_view()
        );
    }

    #[test]
    fn hold_any_sees_each_flag() {
        assert!(!Hold::default().any());
        for hold in [
            Hold {
                audio: true,
                ..Hold::default()
            },
            Hold {
                form_dirty: true,
                ..Hold::default()
            },
            Hold {
                keep_awake: true,
                ..Hold::default()
            },
        ] {
            assert!(hold.any());
        }
    }

    #[test]
    fn host_is_the_urls_host() {
        let mut t = tab(1, Life::Record, 0);
        assert_eq!(t.host(), None);
        t.url = Some(url("https://Meet.Example/room"));
        assert_eq!(t.host(), Some("meet.example"));
        t.url = Some(url("about:blank"));
        assert_eq!(t.host(), None);
    }
}
