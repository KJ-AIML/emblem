//! `Persisted<T>`: the only thing the store writes (R4, private means nothing on disk).
//!
//! A `Persisted<Record>` is built by one function, `Persisted::from_event`, and that function
//! says no (`None`) for anything whose `Persistence` is `Never`: a private tab, a bench tab, a
//! tab the state does not know. The field is private and there is no other constructor, so code
//! outside this module cannot make one by hand. The store's write functions (`ProfileTx::put`)
//! take a `&Persisted<Record>` and nothing else, so a private tab's event has no way to reach
//! the disk.

use emblem_domain::history::Entry;
use emblem_domain::{
    BookmarkTree, BrowserState, DownloadEntry, Event, History, IconKey, Persistence, Png, Profile,
    SessionDoc, Space,
};
use emblem_primitives::{DownloadId, Millis, ProfileId, SpaceId};
use serde::{Deserialize, Serialize};

use emblem_blueprint::Settings;

/// The profile's spaces, whole: what the `spaces` table keeps. `current` is the space the next
/// launch opens. A stored document is read tolerantly (`Store::load_spaces`): a missing field is
/// the first space, a wrong list is mended (`Spaces::from_parts`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpacesDoc {
    #[serde(default)]
    pub list: Vec<Space>,
    #[serde(default = "first_space")]
    pub current: SpaceId,
    /// The id the next space gets (`Spaces::next_space_id`): above every id that was ever used, so
    /// the id of a deleted space is not made again. Only grows. A row written before this field
    /// existed has none (0), and the list alone decides (`Spaces::with_next` never lowers a mark).
    #[serde(default)]
    pub next: u64,
}

fn first_space() -> SpaceId {
    SpaceId::FIRST
}

/// The person's profiles, whole: what the `profiles` table of the world's file keeps. `current` is
/// the profile the next launch opens (`Store::load_profiles` reads it as `SpacesDoc` is read).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfilesDoc {
    #[serde(default)]
    pub list: Vec<Profile>,
    #[serde(default = "ProfileId::personal")]
    pub current: ProfileId,
    /// The number of the next profile, `p<next>` (`Profiles::next_number`): above every profile that
    /// was ever made, so a deleted profile's id (its folder, its WebKit store) is not made again.
    /// Only grows. A row written before this field existed has none (0): the list alone decides.
    #[serde(default)]
    pub next: u64,
}

/// The sites a sign-in is never offered a save for (P4, `Site::text`), whole: what the
/// `vault_never` table of the world's file keeps (one vault per world). A host list, never a
/// username or a password.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct VaultNeverDoc {
    #[serde(default)]
    pub sites: Vec<String>,
}

/// What the store keeps, one row's worth.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Record {
    /// The tabs that come back after a restart (the whole document; the latest one wins).
    Session(SessionDoc),
    /// One page of the history, as the history holds it after the visit (its count and last
    /// visit included); a later record for the same `key` replaces an earlier one.
    Visit {
        /// `History::key` of the page.
        key: String,
        entry: Entry,
    },
    /// The settings (the whole record; the latest one wins).
    Settings(Settings),
    /// The icon of one site, fetched at `at`; a later record for the same `site` replaces an
    /// earlier one. `evicted` are the sites whose icon the state dropped to make room for this one
    /// (`BrowserState::icons_dropped`, the count cap and the byte budget): their rows go from the
    /// store with it. `ProfileTx::put` writes the row only; the writer deletes the rows of
    /// `evicted` (`ProfileTx::remove_icons`) before it writes the icons that wait.
    Icon {
        site: IconKey,
        png: Png,
        at: Millis,
        evicted: Vec<IconKey>,
    },
    /// One download's row as the list holds it after the event; `entry: None` removes the row
    /// (`download.remove`, `download.clear`). A later record for the same `id` replaces an
    /// earlier one. Never made for a private or bench tab's download (R4).
    ///
    /// `evicted` are the downloads whose row the state dropped to make room for this one
    /// (`BrowserState::downloads_dropped`, the cap of `downloads::DOWNLOAD_CAP`): their rows go
    /// from the store with it. As for `Icon`, `ProfileTx::put` writes this row only and the writer
    /// deletes the rows of `evicted` (`ProfileTx::remove_downloads`) before the rows that wait.
    Download {
        id: DownloadId,
        entry: Option<DownloadEntry>,
        evicted: Vec<DownloadId>,
    },
    /// The person's bookmarks, the whole tree (the latest one wins). A document of more than 4 MiB
    /// is refused on write (`StoreError::TooLarge`): the next read would set it aside.
    Bookmarks(BookmarkTree),
    /// The whole row of `host` in the Curtain: every rule the person hid there (`curtain`; the
    /// latest one wins). No rules deletes the row (the last rule was removed). Never made for a
    /// private or bench tab's rule (R4). A row of more than `curtain::MAX_ROW_BYTES` is refused on
    /// write (`StoreError::TooLarge`): the next read would set it aside.
    CurtainHost {
        host: String,
        rules: Vec<emblem_domain::curtain::HiddenRule>,
    },
    /// The zoom of the site `host` as the state holds it now (#9); `None` deletes the row (the site is
    /// at 100 % again, was taken off the list, or made room for another). A later record for the
    /// same `host` replaces an earlier one. Never made for a private or bench tab's zoom (R4).
    SiteZoom {
        host: String,
        level: Option<emblem_domain::zoom::SiteLevel>,
    },
    /// Every site's zoom was cleared (`zoom.clear`): all the rows go. Like `HistoryCleared`, the
    /// writer does it in order with the records around it, and compacts the file
    /// (`Store::clear_zoom`): the names of the sites do not stay in it.
    SiteZoomsCleared,
    /// The page `key` (`History::key`) left the history (`history.remove`): its row is deleted. It
    /// replaces any earlier record of the page and is replaced by a later one (the page was
    /// visited again).
    VisitRemoved { key: String },
    /// The history was cleared from `since` on (`history.clear`; 0 is everything): the rows of the
    /// pages last visited at or after `since` are deleted, and so are the quarantined records that
    /// held addresses and were set aside since (`visit.*`, `session.*`, `download.*`). The
    /// icons of the sites no page is left on (for everything, all of them) go too, and so does the
    /// `from` of the download rows that started at or after `since`. The writer does it on its own
    /// thread, in order with the records around it, and then compacts the file (`Store::clear_history`): the deleted bytes do not stay in it.
    HistoryCleared { since: Millis },
    /// The profile's spaces, the whole list and which is current (the latest one wins). Made by
    /// `SpaceAdded`, `SpaceRenamed`, `SpaceIconSet`, `SpaceAccentSet`, `SpaceMoved`, `SpaceRemoved` and
    /// `SpaceEntered`. It holds no tab, so no private tab can be in it (R4); the tabs of every space are in the
    /// session (`SessionDoc::capture_all`), see `Persisted::companion`.
    Spaces(SpacesDoc),
    /// The person's profiles, the whole list and which is current (the latest one wins). Made by
    /// `ProfileAdded`, `ProfileRenamed`, `ProfileRemoved` and `ProfileSwitched`. It goes to the
    /// world's file (the app routes it there); the spaces of each profile are in that profile's own.
    Profiles(ProfilesDoc),
    /// The vault's Never sites, the whole list (the latest one wins). Made by `VaultNeverAdded` and
    /// `VaultNeverRemoved`. It goes to the world's file (the app routes it there, as `Profiles`).
    VaultNever(VaultNeverDoc),
}

/// A value that may be written to disk. Only `Persisted::from_event` makes one.
///
/// ```compile_fail,E0423
/// use emblem_blueprint::Settings;
/// use emblem_store::{Persisted, Record};
/// // The field is private, so a `Persisted` cannot be built outside this module.
/// let _ = Persisted(Record::Settings(Settings::default()));
/// ```
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Persisted<T>(T);

impl<T> Persisted<T> {
    /// The value.
    pub fn get(&self) -> &T {
        &self.0
    }

    /// The value, consumed.
    pub fn into_inner(self) -> T {
        self.0
    }
}

impl Persisted<Record> {
    /// The record that `event` leaves in the store, or `None` when it leaves none.
    ///
    /// **Call it after `state.apply(event)`.** `Event::persistence` is documented to run after
    /// the event is applied (so a tab that was just closed is still found in the closed list),
    /// and the record is built from that same state: the session is `SessionDoc::capture` of the
    /// strip as it is now, the visit is the history's entry as it is now, the settings are the
    /// settings as they are now. The engine therefore does, for every event:
    ///
    /// ```text
    /// state.apply(&event);
    /// if let Some(p) = Persisted::from_event(&event, &state) { writer.submit(p); }
    /// ```
    ///
    /// - `None` whenever `event.persistence(state)` is `Never` (R4). That covers `TabOpened` of a
    ///   private or bench tab and every later event about it.
    /// - A tab event that the session document shows (`TabOpened`, `TabClosed`, `TabSelected`,
    ///   `TabMoved`, `TabPinned`, `TabNavigated`, `TabTitle`, `TabRenamed`, `TabMuted`,
    ///   `TabMovedToSpace`) gives `Record::Session`: the session of the whole state, the tabs of every space
    ///   (`SessionDoc::capture_all`), whichever space the tab is in. A private tab is not in it
    ///   (`capture` leaves it out) even while it is selected, in any space.
    /// - `Visited` and `VisitTitled` give `Record::Visit` from the history entry of that page
    ///   (after the visit, or after the title was set); `None` if the history does not have the
    ///   page (an `about:` page, a key that is too long, a title for a page never visited).
    /// - `SettingsChanged` gives `Record::Settings`. So do `ShieldPaused`, `PopupSiteAllowed` and a
    ///   normal tab's `CaptureSiteAllowed` (a private tab's is `Never`, #80):
    ///   the hosts where the Shield is paused and the sites allowed to open pop-ups are part of
    ///   `Settings`.
    /// - `IconStored` gives `Record::Icon`, from the event itself (only for a tab that may
    ///   persist: a bench tab's icon stays in memory, R4), with the sites the state dropped for it
    ///   (`BrowserState::icons_dropped`).
    /// - `DownloadStarted` and `DownloadChanged` give `Record::Download` with the row as the list
    ///   holds it now (`None` when the list does not have it: a late report about a removed
    ///   row); `DownloadRemoved` gives `Record::Download {entry: None}`; `DownloadProgress` and
    ///   `DownloadHeld` give `None` (runtime only). Only for a download whose row may be written
    ///   (`Downloads::written`, a tab that may persist, R4).
    /// - `BookmarksChanged` gives `Record::Bookmarks` of the state's tree (the person's own: no tab
    ///   is involved, and `history.clear` never touches it).
    /// - `HiddenAdded` and `HiddenRemoved` give `Record::CurtainHost` with the host's rules as the
    ///   state holds them now (none for a removal of the last one); `HiddenAdded` only for a tab
    ///   that may persist (R4: a private or bench tab's rule is none). `PickBegan`, `PickEnded` and
    ///   `PipChanged` (a tab floats a video) give `None`.
    /// - `SiteZoomed` and `SiteZoomForgotten` give `Record::SiteZoom` with the site's level as the
    ///   state holds it now (none: the row goes); `SiteZoomed` only for a tab that may persist (R4),
    ///   and only for a host the list keeps (`zoom::valid_host`). `SiteZoomsCleared` gives
    ///   `Record::SiteZoomsCleared`. `TabZoomed` gives `None`.
    /// - `HistoryRemoved` gives `Record::VisitRemoved`; `HistoryCleared` gives
    ///   `Record::HistoryCleared {since}` (neither names a tab: the history is the person's).
    /// - `SpaceAdded`, `SpaceRenamed`, `SpaceIconSet`, `SpaceAccentSet`, `SpaceNewTabSet`,
    ///   `SpaceMoved`, `SpaceRemoved` and `SpaceEntered`
    ///   give `Record::Spaces`, the list as the state holds it now (the last two also have a
    ///   session, `companion`); `ProfileAdded`, `ProfileRenamed`, `ProfileRemoved` and
    ///   `ProfileSwitched` give `Record::Profiles`, likewise. None names a tab that the record holds.
    ///   `VaultNeverAdded` and `VaultNeverRemoved` give `Record::VaultNever`, the whole list; the
    ///   seven other vault events give `None` (runtime only, P4).
    ///   `TabLoadBegan` and `TabLoadFailed` give `None` (this run only). So does `SidebarFolded` (the window's fold, this
    ///   run only).
    /// - `TabLife` and `TabHold` give `None`: a session keeps neither (a restored tab is a
    ///   `Record` with no holds), so there is nothing to write. `PressureChanged`,
    ///   `TabCrashReloaded`, `TabLoading`, `PopupBlocked`, `PopupTaken`, `DialogQueued`,
    ///   `DialogClosed` and `CertBypassed` give `None` (their persistence is `Never`: they belong
    ///   to this run; a certificate bypass is never written, inv §5).
    pub fn from_event(event: &Event, state: &BrowserState) -> Option<Persisted<Record>> {
        if event.persistence(state) == Persistence::Never {
            return None;
        }
        // No `_` arm: a new event must be put in one of these groups on purpose.
        let record = match event {
            Event::TabOpened(_)
            | Event::TabClosed(_)
            | Event::TabSelected { .. }
            | Event::TabMoved { .. }
            | Event::TabPinned { .. }
            | Event::TabNavigated { .. }
            | Event::TabTitle { .. }
            | Event::TabRenamed { .. }
            | Event::TabMuted { .. }
            | Event::TabMovedToSpace { .. }
            | Event::TabMovedToWindow { .. }
            | Event::WindowOpened { .. }
            | Event::WindowFocused { .. }
            | Event::WindowClosed { .. }
            | Event::WindowFramed { .. }
            | Event::SplitMade { .. }
            | Event::SplitSeparated { .. }
            | Event::SplitSwapped { .. }
            | Event::SplitRotated { .. }
            | Event::SplitResized { .. } => Record::Session(SessionDoc::capture_all(state)),
            Event::Visited { url, .. } | Event::VisitTitled { url, .. } => Record::Visit {
                key: History::key(url),
                entry: state.history.get(url)?.clone(),
            },
            Event::SettingsChanged(_)
            | Event::ShieldPaused { .. }
            | Event::PopupSiteAllowed { .. }
            // Only a normal tab's: a private tab's is `Never` and never reaches this match (R4).
            | Event::CaptureSiteAllowed { .. } => Record::Settings(state.settings.clone()),
            // The fetch of a page that was loading when the history was cleared: the state did not
            // keep it, and the store must not write it (`BrowserState::icon_is_stale`).
            Event::IconStored { key, at, .. } if state.icon_is_stale(key, *at) => return None,
            Event::IconStored { key, png, at, .. } => Record::Icon {
                site: key.clone(),
                png: png.clone(),
                at: *at,
                evicted: state.icons_dropped.clone(),
            },
            Event::DownloadStarted { id, .. } => Record::Download {
                id: *id,
                entry: Some(state.downloads.entries.get(id)?.clone()),
                evicted: state.downloads_dropped.clone(),
            },
            Event::DownloadChanged { id, .. } => Record::Download {
                id: *id,
                entry: Some(state.downloads.entries.get(id)?.clone()),
                evicted: Vec::new(),
            },
            Event::DownloadRemoved { id } => Record::Download {
                id: *id,
                entry: None,
                evicted: Vec::new(),
            },
            Event::BookmarksChanged(_) => Record::Bookmarks(state.bookmarks.clone()),
            Event::HiddenAdded { host, .. } | Event::HiddenRemoved { host, .. } => {
                Record::CurtainHost {
                    host: host.clone(),
                    rules: state.curtain.rules(host).to_vec(),
                }
            }
            Event::SiteZoomed { host, .. } | Event::SiteZoomForgotten { host } => {
                if !emblem_domain::zoom::valid_host(host) {
                    return None;
                }
                Record::SiteZoom {
                    host: host.clone(),
                    level: state.zoom.site(host),
                }
            }
            Event::SiteZoomsCleared => Record::SiteZoomsCleared,
            Event::SpaceAdded { .. }
            | Event::SpaceRenamed { .. }
            | Event::SpaceIconSet { .. }
            | Event::SpaceAccentSet { .. }
            | Event::SpaceNewTabSet { .. }
            | Event::SpaceMoved { .. }
            | Event::SpaceRemoved { .. }
            | Event::SpaceEntered { .. } => Record::Spaces(SpacesDoc {
                list: state.spaces.list().to_vec(),
                current: state.spaces.current(),
                next: state.spaces.next_space_id().get(),
            }),
            Event::ProfileAdded { .. }
            | Event::ProfileRenamed { .. }
            | Event::ProfileRemoved { .. }
            | Event::ProfileSwitched { .. } => Record::Profiles(ProfilesDoc {
                list: state.profiles.list().to_vec(),
                current: state.profiles.current().clone(),
                next: state.profiles.next_number(),
            }),
            Event::VaultNeverAdded { .. } | Event::VaultNeverRemoved { .. } => {
                Record::VaultNever(VaultNeverDoc {
                    sites: state.vault.never.iter().cloned().collect(),
                })
            }
            Event::HistoryRemoved { key } => Record::VisitRemoved { key: key.clone() },
            Event::HistoryCleared { since, .. } => Record::HistoryCleared { since: *since },
            Event::DownloadProgress { .. }
            | Event::DownloadHeld { .. }
            | Event::TabLife { .. }
            | Event::TabHold { .. }
            | Event::PressureChanged(_)
            | Event::TabCrashReloaded(_)
            | Event::TabLoading { .. }
            | Event::PopupBlocked { .. }
            | Event::PopupTaken { .. }
            | Event::DialogQueued { .. }
            | Event::DialogClosed { .. }
            | Event::CertBypassed { .. }
            | Event::DownloadSiteAllowed { .. }
            | Event::ReaderOpened { .. }
            | Event::PickBegan { .. }
            | Event::PickEnded { .. }
            | Event::PipChanged { .. }
            | Event::UpdateChanged { .. }
            | Event::SidebarFolded(_)
            | Event::TabZoomed { .. }
            | Event::TabLoadBegan { .. }
            | Event::TabLoadFailed { .. }
            | Event::VaultIndexLoaded { .. }
            | Event::VaultOfferShown { .. }
            | Event::VaultOfferClosed { .. }
            | Event::VaultSignIn { .. }
            | Event::VaultPromptShown { .. }
            | Event::VaultPromptClosed { .. }
            | Event::VaultOff
            | Event::ClosedWindowTaken
            | Event::WindowsKept { .. } => {
                return None;
            }
        };
        Some(Persisted(record))
    }

    /// The second record an event leaves, for the two events that change the list of spaces and the
    /// tabs together: `SpaceEntered` (the current space's tabs and a parked space's trade places, and
    /// `current_space` moves) and `SpaceRemoved` (a space's tabs are gone). The first record
    /// (`from_event`) is the list of spaces; this is the session of the whole state
    /// (`SessionDoc::capture_all`, private and bench tabs left out), so what is on disk never keeps a
    /// deleted space's tabs, and the saved current space is the one the person left open. `None` for
    /// any other event. Call it after `state.apply(event)`, like `from_event`, and hand both to the
    /// writer, the list first.
    pub fn companion(event: &Event, state: &BrowserState) -> Option<Persisted<Record>> {
        if event.persistence(state) == Persistence::Never {
            return None;
        }
        match event {
            Event::SpaceEntered { .. } | Event::SpaceRemoved { .. } => {
                Some(Persisted(Record::Session(SessionDoc::capture_all(state))))
            }
            _ => None,
        }
    }
}

/// Builders for the tests of this crate: a `BrowserState` driven like the engine drives it.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::*;
    use emblem_domain::Tab;
    use emblem_primitives::{Millis, SiteUrl, TabId};

    pub fn url(s: &str) -> SiteUrl {
        SiteUrl::parse(s).unwrap()
    }

    /// A browser state and the engine's two steps for each event: apply it, then ask for its
    /// record.
    #[derive(Debug, Default)]
    pub struct Browser {
        pub state: BrowserState,
    }

    impl Browser {
        pub fn new() -> Browser {
            Browser::default()
        }

        /// Applies `event`, then builds its record, as the engine does.
        pub fn emit(&mut self, event: Event) -> Option<Persisted<Record>> {
            self.state.apply(&event);
            Persisted::from_event(&event, &self.state)
        }

        /// Opens tab `id` with a URL and a title; `private` makes it a private tab.
        pub fn open(
            &mut self,
            id: u64,
            page: &str,
            title: &str,
            private: bool,
        ) -> Option<Persisted<Record>> {
            let mut tab = Tab::new(TabId(id), Millis(0));
            tab.url = Some(url(page));
            tab.title = title.to_owned();
            tab.private = private;
            self.emit(Event::TabOpened(tab))
        }

        /// Tab `tab` commits `page` at `at`.
        pub fn visit(
            &mut self,
            tab: u64,
            page: &str,
            title: &str,
            at: u64,
        ) -> Option<Persisted<Record>> {
            self.emit(Event::Visited {
                tab: TabId(tab),
                url: url(page),
                title: title.to_owned(),
                at: Millis(at),
            })
        }
    }

    /// A session record with one user tab titled `title`.
    pub fn session_record(title: &str) -> Persisted<Record> {
        Browser::new()
            .open(1, "https://example.com/", title, false)
            .unwrap()
    }

    /// A visit record for `page`, the first visit at `at`.
    pub fn visit_record(page: &str, title: &str, at: u64) -> Persisted<Record> {
        let mut b = Browser::new();
        b.open(1, "https://example.com/", "", false).unwrap();
        b.visit(1, page, title, at).unwrap()
    }

    /// A bookmarks record: the Bar holds one link, titled `title`.
    pub fn bookmarks_record(title: &str) -> Persisted<Record> {
        let mut tree = emblem_domain::BookmarkTree::new();
        tree.add(
            emblem_domain::BookmarkTree::BAR,
            title,
            &url("https://bookmark.example/"),
        )
        .unwrap();
        Browser::new()
            .emit(Event::BookmarksChanged(Box::new(tree)))
            .unwrap()
    }

    /// A settings record with the shield switched to `shield`.
    pub fn settings_record(shield: bool) -> Persisted<Record> {
        let settings = Settings {
            shield,
            ..Settings::default()
        };
        Browser::new()
            .emit(Event::SettingsChanged(settings))
            .unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::*;
    use super::*;
    use emblem_domain::{Hold, Life, TabOrigin};
    use emblem_primitives::{Millis, TabId};

    fn session_of(p: &Persisted<Record>) -> &SessionDoc {
        match p.get() {
            Record::Session(doc) => doc,
            other => panic!("a session record was expected, got {other:?}"),
        }
    }

    #[test]
    fn private_event_has_no_persisted() {
        let mut b = Browser::new();
        // The tab opened is private: no record, and the state it leaves has the tab in it.
        assert_eq!(
            b.open(1, "https://private-marker.test/", "secret", true),
            None
        );
        assert!(b.state.strip.get(TabId(1)).is_some());
        // The brief's case in its plainest form: the event alone, against an empty state.
        let mut tab = emblem_domain::Tab::new(TabId(2), Millis(0));
        tab.private = true;
        assert_eq!(
            Persisted::from_event(&Event::TabOpened(tab), &BrowserState::default()),
            None
        );
    }

    fn hide(tab: u64, host: &str, selector: &str) -> Event {
        Event::HiddenAdded {
            tab: TabId(tab),
            host: host.to_owned(),
            rule: emblem_domain::curtain::HiddenRule {
                selector: selector.to_owned(),
                label: "div Ad".to_owned(),
                at: Millis(5),
            },
        }
    }

    #[test]
    fn private_tab_rules_not_persisted() {
        let mut b = Browser::new();
        assert!(b.open(1, "https://example.com/", "user", false).is_some());
        assert_eq!(b.open(2, "https://example.com/", "private", true), None);
        let mut bench = emblem_domain::Tab::new(TabId(3), Millis(0));
        bench.origin = TabOrigin::Bench;
        assert_eq!(b.emit(Event::TabOpened(bench)), None);

        // R4: a rule made in a private or bench tab has no record at all, however it is asked
        // for, and the event alone against an empty state has none either.
        assert_eq!(b.emit(hide(2, "example.com", "#private-marker")), None);
        assert_eq!(b.emit(hide(3, "example.com", "#bench-marker")), None);
        assert_eq!(b.emit(hide(99, "example.com", "#unknown-marker")), None);
        assert_eq!(
            Persisted::from_event(&hide(2, "example.com", "#x"), &BrowserState::default()),
            None
        );
        // The private tab still hides it for itself, in memory, for the tab only: the persisted
        // list is the person's own and holds nothing of it.
        assert!(b.state.curtain.rules("example.com").is_empty());
        assert_eq!(
            b.state.curtain_tabs[&TabId(2)].rules("example.com").len(),
            1
        );
        assert_eq!(
            b.state.curtain_tabs[&TabId(3)].rules("example.com").len(),
            1
        );

        // A normal tab's rule is the whole row of its host, as the state holds it now.
        let p = b.emit(hide(1, "example.com", "#a")).unwrap();
        let rows = |p: &Persisted<Record>| match p.get() {
            Record::CurtainHost { host, rules } => (host.clone(), rules.clone()),
            other => panic!("a curtain row was expected, got {other:?}"),
        };
        let (host, rules) = rows(&p);
        assert_eq!(host, "example.com");
        assert_eq!(
            rules.iter().map(|r| &*r.selector).collect::<Vec<_>>(),
            ["#a"]
        );
        let p = b.emit(hide(1, "example.com", "#b")).unwrap();
        assert_eq!(rows(&p).1.len(), 2);
        // Another host is a row of its own.
        let p = b.emit(hide(1, "other.test", "#c")).unwrap();
        assert_eq!(rows(&p).0, "other.test");
        // Removing the last rule of a host gives the empty row: the store deletes it.
        let p = b
            .emit(Event::HiddenRemoved {
                host: "other.test".to_owned(),
                selector: "#c".to_owned(),
            })
            .unwrap();
        assert_eq!(rows(&p), ("other.test".to_owned(), vec![]));
        // No private marker is in any record the run made.
        let none = b
            .state
            .curtain
            .rules("example.com")
            .iter()
            .all(|r| !r.selector.contains("marker"));
        assert!(none);
    }

    #[test]
    fn bench_event_has_no_persisted() {
        let mut b = Browser::new();
        let mut tab = emblem_domain::Tab::new(TabId(1), Millis(0));
        tab.origin = TabOrigin::Bench;
        assert_eq!(b.emit(Event::TabOpened(tab)), None);
        assert_eq!(b.visit(1, "https://bench-marker.test/", "t", 1), None);
    }

    #[test]
    fn every_event_about_a_private_tab_has_no_persisted() {
        let mut b = Browser::new();
        assert!(b.open(1, "https://example.com/", "user", false).is_some());
        assert_eq!(
            b.open(2, "https://private-marker.test/", "secret", true),
            None
        );
        let id = TabId(2);
        let events = [
            Event::TabSelected { id, at: Millis(9) },
            Event::TabMoved { id, to: 0 },
            Event::TabPinned { id, pinned: true },
            Event::TabNavigated {
                id,
                url: url("https://private-marker.test/next"),
            },
            Event::TabTitle {
                id,
                title: "secret".to_owned(),
            },
            Event::TabRenamed {
                id,
                name: Some("secret-name".to_owned()),
            },
            Event::TabLife {
                id,
                life: Life::Sleeping,
                surface: None,
            },
            Event::TabHold {
                id,
                hold: Hold::default(),
            },
            Event::Visited {
                tab: id,
                url: url("https://private-marker.test/next"),
                title: "secret".to_owned(),
                at: Millis(9),
            },
            // Split view (#28): a pair with a private page, either side, is never written.
            Event::SplitMade {
                left: TabId(1),
                right: id,
            },
            Event::SplitMade {
                left: id,
                right: TabId(1),
            },
            Event::SplitSeparated { tab: id },
            Event::SplitSwapped { tab: id },
            Event::SplitRotated { tab: id },
            Event::SplitResized {
                tab: id,
                permille: 300,
            },
            Event::TabClosed(id),
        ];
        for e in events {
            assert_eq!(b.emit(e.clone()), None, "{e:?}");
            assert_eq!(
                Persisted::from_event(&e, &BrowserState::default()),
                None,
                "{e:?} about no tab"
            );
        }
    }

    #[test]
    fn a_user_tabs_rename_writes_the_session_with_its_name() {
        let mut b = Browser::new();
        assert!(b.open(1, "https://example.com/", "user", false).is_some());
        let written = b.emit(Event::TabRenamed {
            id: TabId(1),
            name: Some("Mine".to_owned()),
        });
        let Some(Record::Session(doc)) = written.map(Persisted::into_inner) else {
            panic!("a rename writes the session");
        };
        assert_eq!(doc.tabs[0].name.as_deref(), Some("Mine"));
    }

    #[test]
    fn a_user_pairs_split_events_write_the_session() {
        // Split view (#28): the pair is saved with its space, so each change writes the session.
        let mut b = Browser::new();
        assert!(b.open(1, "https://a.test/", "a", false).is_some());
        assert!(b.open(2, "https://b.test/", "b", false).is_some());
        for e in [
            Event::SplitMade {
                left: TabId(1),
                right: TabId(2),
            },
            Event::SplitSwapped { tab: TabId(1) },
            Event::SplitRotated { tab: TabId(1) },
            Event::SplitResized {
                tab: TabId(2),
                permille: 300,
            },
            Event::SplitSeparated { tab: TabId(1) },
        ] {
            let written = b.emit(e.clone()).map(Persisted::into_inner);
            assert!(matches!(written, Some(Record::Session(_))), "{e:?}");
        }
    }

    #[test]
    fn a_private_visit_has_no_persisted_even_if_the_history_held_the_page() {
        // The state keeps private visits out of the history; if it ever failed to, the record
        // must still not be built.
        let mut b = Browser::new();
        assert_eq!(
            b.open(1, "https://private-marker.test/", "secret", true),
            None
        );
        b.state
            .history
            .record(&url("https://private-marker.test/"), "secret", Millis(1));
        assert_eq!(
            b.visit(1, "https://private-marker.test/", "secret", 2),
            None
        );
    }

    /// WA-10 (b): the icon that lands after a clear, for a site the clear took, has no record (the state
    /// did not keep it, and the store must not write it either).
    #[test]
    fn an_icon_that_lands_after_a_clear_for_a_cleared_site_has_no_persisted() {
        let mut b = Browser::new();
        b.open(1, "https://start.test/", "", false).unwrap();
        b.visit(1, "https://taken.test/page", "Taken", 200).unwrap();
        b.emit(Event::HistoryCleared {
            since: Millis(150),
            at: Millis(1_000),
        })
        .unwrap();
        let icon = |site: &str, at: u64| Event::IconStored {
            tab: TabId(1),
            key: emblem_domain::IconKey::of(&url(site)).unwrap(),
            png: emblem_testkit::png_1x1().unwrap(),
            at: Millis(at),
        };
        assert_eq!(b.emit(icon("https://taken.test/", 1_001)), None);
        // A site the clear did not take is written as before.
        assert!(b.emit(icon("https://fresh.test/", 1_002)).is_some());
    }

    #[test]
    fn an_event_about_an_unknown_tab_has_no_persisted() {
        let mut b = Browser::new();
        let ghost = TabId(99);
        assert_eq!(
            b.emit(Event::TabTitle {
                id: ghost,
                title: "x".to_owned()
            }),
            None
        );
        assert_eq!(b.visit(99, "https://ghost.test/", "x", 1), None);
    }

    #[test]
    fn tab_events_become_a_session_record_of_the_state_after_the_event() {
        let mut b = Browser::new();
        let p = b.open(1, "https://a.test/", "A", false).unwrap();
        assert_eq!(session_of(&p).tabs.len(), 1);

        // A private tab opens: no record. The next session record does not show it.
        assert_eq!(
            b.open(2, "https://private-marker.test/", "secret", true),
            None
        );
        let p = b.open(3, "https://c.test/", "C", false).unwrap();
        let doc = session_of(&p);
        let urls: Vec<_> = doc
            .tabs
            .iter()
            .map(|t| t.url.as_ref().map(|u| u.as_str().to_owned()))
            .collect();
        assert_eq!(
            urls,
            [
                Some("https://a.test/".to_owned()),
                Some("https://c.test/".to_owned())
            ]
        );

        // Each of these changes what the session shows, and each gives a session.
        let id = TabId(1);
        let after = [
            Event::TabSelected { id, at: Millis(5) },
            Event::TabMoved { id, to: 1 },
            Event::TabPinned { id, pinned: true },
            Event::TabNavigated {
                id,
                url: url("https://a.test/next"),
            },
            Event::TabTitle {
                id,
                title: "A2".to_owned(),
            },
            Event::TabClosed(TabId(3)),
        ];
        for e in after {
            let p = b
                .emit(e.clone())
                .unwrap_or_else(|| panic!("no record for {e:?}"));
            assert_eq!(
                *session_of(&p),
                SessionDoc::capture(&b.state.strip),
                "{e:?}"
            );
        }
        // The last one closed tab 3: it is not in the session any more.
        let p = b
            .emit(Event::TabTitle {
                id,
                title: "A3".to_owned(),
            })
            .unwrap();
        let titles: Vec<_> = session_of(&p)
            .tabs
            .iter()
            .map(|t| t.title.as_str())
            .collect();
        assert_eq!(titles, ["A3"]);
    }

    #[test]
    fn selecting_a_private_tab_leaves_the_session_without_a_selection() {
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        assert_eq!(
            b.open(2, "https://private-marker.test/", "secret", true),
            None
        );
        // Selecting the user tab: a session, selected. Selecting the private one is Never.
        let p = b
            .emit(Event::TabSelected {
                id: TabId(1),
                at: Millis(1),
            })
            .unwrap();
        assert_eq!(session_of(&p).selected, Some(0));
        assert_eq!(
            b.emit(Event::TabSelected {
                id: TabId(2),
                at: Millis(2)
            }),
            None
        );
        // The next record that is written does not name the private tab as selected.
        let p = b
            .emit(Event::TabTitle {
                id: TabId(1),
                title: "A2".to_owned(),
            })
            .unwrap();
        assert_eq!(session_of(&p).selected, None);
    }

    #[test]
    fn visited_becomes_the_history_entry_from_the_state() {
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let first = b.visit(1, "https://example.com/x#top", "One", 10).unwrap();
        let second = b
            .visit(1, "https://user:s3cret@example.com/x", "Two", 20)
            .unwrap();
        let expect = |p: &Persisted<Record>, count: u32, last: u64, title: &str| match p.get() {
            Record::Visit { key, entry } => {
                assert_eq!(key, "https://example.com/x");
                assert_eq!(entry.url.as_str(), "https://example.com/x");
                assert_eq!(
                    (entry.count, entry.last, entry.title.as_str()),
                    (count, Millis(last), title)
                );
            }
            other => panic!("a visit was expected, got {other:?}"),
        };
        expect(&first, 1, 10, "One");
        // The second record is the entry after the second visit: the count moved on, and the
        // credentials are gone from the key and from the URL.
        expect(&second, 2, 20, "Two");
        assert!(!format!("{second:?}").contains("s3cret"));
    }

    #[test]
    fn history_removed_and_cleared_make_their_records() {
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        b.visit(1, "https://example.com/x", "X", 10).unwrap();
        let removed = b
            .emit(Event::HistoryRemoved {
                key: "https://example.com/x".to_owned(),
            })
            .unwrap();
        assert_eq!(
            *removed.get(),
            Record::VisitRemoved {
                key: "https://example.com/x".to_owned()
            }
        );
        let cleared = b
            .emit(Event::HistoryCleared {
                since: Millis(7),
                at: Millis(9),
            })
            .unwrap();
        assert_eq!(*cleared.get(), Record::HistoryCleared { since: Millis(7) });
        // The stamp of a load is about this run: nothing to write.
        assert_eq!(
            b.emit(Event::TabLoadBegan {
                id: TabId(1),
                at: Millis(1)
            }),
            None
        );
        // Nor is a failed load, or the address that failed.
        assert_eq!(
            b.emit(Event::TabLoadFailed {
                id: TabId(1),
                url: emblem_primitives::SiteUrl::parse("https://nowhere.invalid/").ok(),
                why: emblem_domain::LoadFailure::NotFound,
            }),
            None
        );
    }

    #[test]
    fn a_title_becomes_the_history_entry_with_its_count_and_last_visit_kept() {
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        b.visit(1, "https://example.com/x", "", 10).unwrap();
        let titled = b
            .emit(Event::VisitTitled {
                tab: TabId(1),
                url: url("https://example.com/x#top"),
                title: "Page X".to_owned(),
            })
            .unwrap();
        match titled.get() {
            Record::Visit { key, entry } => {
                assert_eq!(key, "https://example.com/x");
                assert_eq!(
                    (entry.count, entry.last, entry.title.as_str()),
                    (1, Millis(10), "Page X")
                );
            }
            other => panic!("a visit was expected, got {other:?}"),
        }
        // A title for a page the history does not have leaves nothing to write.
        let none = b.emit(Event::VisitTitled {
            tab: TabId(1),
            url: url("https://example.com/never-visited"),
            title: "Nope".to_owned(),
        });
        assert_eq!(none, None);
        // And a load is never written.
        assert_eq!(
            b.emit(Event::TabLoading {
                id: TabId(1),
                loading: true
            }),
            None
        );
    }

    #[test]
    fn a_title_from_a_private_or_bench_tab_has_no_persisted() {
        let mut b = Browser::new();
        b.open(1, "https://private-marker.test/", "secret", true);
        let mut bench = emblem_domain::Tab::new(TabId(2), Millis(0));
        bench.origin = TabOrigin::Bench;
        b.emit(Event::TabOpened(bench));
        for tab in [1, 2] {
            assert_eq!(
                b.emit(Event::VisitTitled {
                    tab: TabId(tab),
                    url: url("https://private-marker.test/"),
                    title: "secret".to_owned(),
                }),
                None
            );
        }
        assert!(b.state.history.is_empty());
    }

    #[test]
    fn a_visit_the_history_did_not_keep_has_no_persisted() {
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        assert_eq!(b.visit(1, "about:blank", "", 1), None);
        let long = format!("https://a.test/{}", "x".repeat(3000));
        assert_eq!(b.visit(1, &long, "", 1), None);
    }

    #[test]
    fn settings_events_become_a_settings_record_of_the_state() {
        let mut b = Browser::new();
        let settings = Settings {
            shield: !Settings::default().shield,
            ..Settings::default()
        };
        let p = b.emit(Event::SettingsChanged(settings.clone())).unwrap();
        assert_eq!(*p.get(), Record::Settings(settings));

        // Pausing the Shield on a host changes `shield_paused_hosts`, which is in `Settings`.
        let p = b
            .emit(Event::ShieldPaused {
                host: "a.test".to_owned(),
                paused: true,
            })
            .unwrap();
        match p.get() {
            Record::Settings(s) => assert!(s.shield_paused_hosts.contains("a.test")),
            other => panic!("settings were expected, got {other:?}"),
        }
        let p = b
            .emit(Event::ShieldPaused {
                host: "a.test".to_owned(),
                paused: false,
            })
            .unwrap();
        match p.get() {
            Record::Settings(s) => assert!(s.shield_paused_hosts.is_empty()),
            other => panic!("settings were expected, got {other:?}"),
        }
    }

    #[test]
    fn a_bookmarks_change_becomes_the_whole_document_of_the_state() {
        let mut b = Browser::new();
        // Whatever tabs are open (a private one too), the record is the tree and nothing else.
        b.open(1, "https://a.test/", "A", false).unwrap();
        assert_eq!(
            b.open(2, "https://private-marker.test/", "secret", true),
            None
        );
        let mut tree = emblem_domain::BookmarkTree::new();
        tree.add(
            emblem_domain::BookmarkTree::ROOT,
            "Saved",
            &url("https://saved.test/"),
        )
        .unwrap();
        let p = b
            .emit(Event::BookmarksChanged(Box::new(tree.clone())))
            .unwrap();
        assert_eq!(*p.get(), Record::Bookmarks(tree));
        assert_eq!(*p.get(), Record::Bookmarks(b.state.bookmarks.clone()));
    }

    #[test]
    fn life_and_hold_events_have_no_record() {
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let id = TabId(1);
        assert_eq!(
            b.emit(Event::TabLife {
                id,
                life: Life::Sleeping,
                surface: None
            }),
            None
        );
        assert_eq!(
            b.emit(Event::TabHold {
                id,
                hold: Hold {
                    audio: true,
                    ..Hold::default()
                }
            }),
            None
        );
    }

    #[test]
    fn a_sidebar_fold_has_no_record() {
        // The fold is this window's, this run's (R4 holds trivially): no `Persisted` is made for
        // it, with a normal tab selected, a private one, or no tab at all.
        let mut b = Browser::new();
        for folded in [true, false] {
            assert_eq!(b.emit(Event::SidebarFolded(folded)), None, "{folded}");
        }
        b.open(1, "https://a.test/", "A", false).unwrap();
        b.open(2, "https://private-marker.test/", "secret", true);
        for folded in [true, false] {
            assert_eq!(b.emit(Event::SidebarFolded(folded)), None, "{folded}");
        }
        assert_eq!(
            Persisted::from_event(&Event::SidebarFolded(true), &BrowserState::default()),
            None
        );
    }

    #[test]
    fn persisted_is_cloneable_and_gives_its_record_back() {
        let p = session_record("t");
        let q = p.clone();
        assert_eq!(p.get(), q.get());
        assert_eq!(q.into_inner(), p.get().clone());
    }

    #[test]
    fn persistence_always_is_what_from_event_checks() {
        // For every event a private tab's state sees, `from_event` agrees with `persistence`.
        let mut b = Browser::new();
        b.open(1, "https://a.test/", "A", false).unwrap();
        let events = [
            Event::TabTitle {
                id: TabId(1),
                title: "x".to_owned(),
            },
            Event::TabTitle {
                id: TabId(2),
                title: "x".to_owned(),
            },
        ];
        for e in events {
            b.state.apply(&e);
            let always = e.persistence(&b.state) == Persistence::Always;
            assert_eq!(
                Persisted::from_event(&e, &b.state).is_some(),
                always,
                "{e:?}"
            );
        }
    }

    // ---- spaces (P5): the session of every space, and the second record of a switch -------------

    fn sid(n: u64) -> SpaceId {
        SpaceId::from_raw(n)
    }

    fn space_of(id: u64, name: &str) -> Space {
        Space {
            id: sid(id),
            name: name.to_owned(),
            icon: "💼".to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent: 0,
            new_tab: None,
        }
    }

    /// Spaces 1 (current, tab 1), 2 (parked: tab 2, tab 3 selected), 3 and 4 (empty); every tab a
    /// user tab at `https://t<n>.test/`.
    fn spread() -> Browser {
        let mut b = Browser::new();
        for n in [2, 3, 4] {
            b.emit(Event::SpaceAdded {
                space: space_of(n, "Work"),
            });
        }
        assert!(b.open(1, "https://t1.test/", "one", false).is_some());
        b.emit(Event::SpaceEntered { space: sid(2) });
        assert!(b.open(2, "https://t2.test/", "two", false).is_some());
        assert!(b.open(3, "https://t3.test/", "three", false).is_some());
        b.emit(Event::TabSelected {
            id: TabId(3),
            at: Millis(1),
        });
        b.emit(Event::SpaceEntered { space: sid(1) });
        b
    }

    fn urls_of(tabs: &[emblem_domain::SessionTab]) -> Vec<String> {
        tabs.iter()
            .map(|t| {
                t.url
                    .as_ref()
                    .map_or(String::new(), |u| u.as_str().to_owned())
            })
            .collect()
    }

    #[test]
    fn a_tab_event_writes_the_session_of_every_space_even_for_a_tab_in_a_parked_one() {
        let mut b = spread();
        // The title of tab 3 in the parked space 2: its session has it, with the current space's
        // tab on top and the parked ones under their space.
        let p = b
            .emit(Event::TabTitle {
                id: TabId(3),
                title: "Three, renamed".to_owned(),
            })
            .expect("a parked tab's event is written like any other's");
        let doc = session_of(&p);
        assert_eq!(doc.current_space, sid(1));
        assert_eq!(urls_of(&doc.tabs), ["https://t1.test/"]);
        assert_eq!(doc.spaces.len(), 1);
        assert_eq!(doc.spaces[0].id, sid(2));
        assert_eq!(
            urls_of(&doc.spaces[0].tabs),
            ["https://t2.test/", "https://t3.test/"]
        );
        assert_eq!(doc.spaces[0].tabs[1].title, "Three, renamed");
        assert_eq!(doc.spaces[0].selected, Some(1));
        // A tab event of the current space writes the same whole.
        let p = b
            .emit(Event::TabTitle {
                id: TabId(1),
                title: "One, renamed".to_owned(),
            })
            .unwrap();
        assert_eq!(session_of(&p).spaces, doc.spaces);
    }

    #[test]
    fn a_tab_that_moves_to_a_space_writes_the_session_and_not_the_list_of_spaces() {
        let mut b = spread();
        let p = b
            .emit(Event::TabMovedToSpace {
                tab: TabId(1),
                space: sid(4),
            })
            .expect("the moved tab is a user tab");
        let doc = session_of(&p);
        assert!(doc.tabs.is_empty(), "the current space has no tab left");
        let by_space: Vec<(u64, Vec<String>)> = doc
            .spaces
            .iter()
            .map(|s| (s.id.get(), urls_of(&s.tabs)))
            .collect();
        assert_eq!(
            by_space,
            [
                (
                    2,
                    vec!["https://t2.test/".to_owned(), "https://t3.test/".to_owned()]
                ),
                (4, vec!["https://t1.test/".to_owned()]),
            ]
        );
    }

    #[test]
    fn a_private_tab_is_never_on_disk_in_any_space_and_never_moves() {
        let mut b = spread();
        assert_eq!(
            b.open(7, "https://private-marker.test/", "secret", true),
            None
        );
        b.emit(Event::SpaceEntered { space: sid(2) });
        // It is in the parked space 1 now; every event about it leaves nothing.
        assert!(b.state.strip_holding(TabId(7)).is_some());
        for event in [
            Event::TabTitle {
                id: TabId(7),
                title: "secret".to_owned(),
            },
            Event::TabNavigated {
                id: TabId(7),
                url: url("https://private-marker.test/next"),
            },
            Event::TabClosed(TabId(7)),
        ] {
            assert_eq!(b.emit(event), None);
        }
        // And what the other tabs leave behind has none of it, in either place.
        let p = b
            .emit(Event::TabTitle {
                id: TabId(3),
                title: "three".to_owned(),
            })
            .unwrap();
        let json = serde_json::to_string(session_of(&p)).unwrap();
        assert!(!json.contains("private-marker"), "{json}");
        // A private tab that is asked to move stays where it is and leaves no record.
        b.open(8, "https://private-marker.test/two", "secret", true);
        assert_eq!(
            b.emit(Event::TabMovedToSpace {
                tab: TabId(8),
                space: sid(4),
            }),
            None
        );
        assert!(b.state.strip.get(TabId(8)).is_some());
    }

    #[test]
    fn entering_a_space_writes_the_list_of_spaces_and_a_second_record_with_the_session() {
        let mut b = spread();
        let event = Event::SpaceEntered { space: sid(2) };
        b.state.apply(&event);
        let first = Persisted::from_event(&event, &b.state).unwrap();
        match first.get() {
            Record::Spaces(doc) => {
                assert_eq!(doc.current, sid(2));
                assert_eq!(doc.list.len(), 4);
            }
            other => panic!("the list of spaces was expected, got {other:?}"),
        }
        let second = Persisted::companion(&event, &b.state).expect("the tabs swapped places");
        let doc = session_of(&second);
        assert_eq!(doc.current_space, sid(2));
        assert_eq!(urls_of(&doc.tabs), ["https://t2.test/", "https://t3.test/"]);
        assert_eq!(doc.selected, Some(1));
        assert_eq!(doc.spaces.len(), 1);
        assert_eq!(doc.spaces[0].id, sid(1));
    }

    #[test]
    fn removing_a_space_writes_a_session_without_its_tabs() {
        let mut b = spread();
        let event = Event::SpaceRemoved { space: sid(2) };
        b.state.apply(&event);
        assert!(matches!(
            Persisted::from_event(&event, &b.state).unwrap().get(),
            Record::Spaces(doc) if doc.list.iter().all(|s| s.id != sid(2))
        ));
        let second = Persisted::companion(&event, &b.state).unwrap();
        let json = serde_json::to_string(session_of(&second)).unwrap();
        assert!(
            !json.contains("t2.test") && !json.contains("t3.test"),
            "{json}"
        );
        assert!(json.contains("t1.test"), "{json}");
    }

    #[test]
    fn a_colour_writes_the_list_of_spaces_with_it_and_no_session() {
        let mut b = spread();
        let event = Event::SpaceAccentSet {
            space: sid(3),
            accent: 5,
        };
        let p = b.emit(event.clone()).expect("a colour is the person's own");
        match p.get() {
            Record::Spaces(doc) => {
                let accents: Vec<u8> = doc.list.iter().map(|s| s.accent).collect();
                assert_eq!(accents, [0, 0, 5, 0], "{doc:?}");
                assert_eq!(doc.current, sid(1));
            }
            other => panic!("the list of spaces was expected, got {other:?}"),
        }
        assert_eq!(Persisted::companion(&event, &b.state), None);
    }

    #[test]
    fn only_a_switch_and_a_removal_have_a_second_record() {
        let b = spread();
        for event in [
            Event::SpaceAdded {
                space: space_of(9, "New"),
            },
            Event::SpaceRenamed {
                space: sid(2),
                name: "x".to_owned(),
            },
            Event::SpaceIconSet {
                space: sid(2),
                icon: "🚀".to_owned(),
            },
            Event::SpaceAccentSet {
                space: sid(2),
                accent: 4,
            },
            Event::SpaceMoved {
                space: sid(2),
                to: 0,
            },
            Event::TabMovedToSpace {
                tab: TabId(1),
                space: sid(2),
            },
            Event::TabTitle {
                id: TabId(1),
                title: "t".to_owned(),
            },
            Event::SettingsChanged(emblem_blueprint::Settings::default()),
        ] {
            assert_eq!(Persisted::companion(&event, &b.state), None, "{event:?}");
        }
    }
}
