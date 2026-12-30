//! `Event`: the facts that change `BrowserState`, and whether each may reach the disk.
//!
//! Commands do no I/O: they return events (and effects). The engine applies the events with
//! `BrowserState::apply` and then asks `Event::persistence` whether the store may write them.

use emblem_blueprint::{NewTabSites, Settings};
use emblem_primitives::{
    DialogId, DownloadId, Millis, PopupId, ProfileId, SiteUrl, SpaceId, SurfaceId, TabId, WindowId,
};
use serde::{Deserialize, Serialize};

use crate::Persistence;
use crate::bookmarks::BookmarkTree;
use crate::browser_windows::WindowFrame;
use crate::curtain::{HiddenRule, PendingPick};
use crate::dialogs::{Capture, Dialog};
use crate::downloads::{DownloadEntry, DownloadState, Held};
use crate::icons::{IconKey, Png};
use crate::popups::BlockedPopup;
use crate::profiles::Profile;
use crate::session::SessionWindow;
use crate::spaces::Space;
use crate::state::BrowserState;
use crate::tabs::{Hold, Life, LoadFailure, Pressure, Tab};
use crate::update::UpdateState;
use crate::vault::{Kept, OfferShown, SavePrompt, signin};

/// Something that happened to the browser's state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    /// A tab was opened, after the selected tab.
    TabOpened(Tab),
    TabClosed(TabId),
    /// The tab was selected at `at`. The tab that was selected before it, and this one, are
    /// stamped with `at` as their last use, which is what the sleep timer counts from.
    TabSelected {
        id: TabId,
        at: Millis,
    },
    /// The tab moved to index `to` (kept inside the pinned or the unpinned part).
    TabMoved {
        id: TabId,
        to: usize,
    },
    TabPinned {
        id: TabId,
        pinned: bool,
    },
    TabNavigated {
        id: TabId,
        url: SiteUrl,
    },
    TabTitle {
        id: TabId,
        title: String,
    },
    /// The person named the tab (Rename Tab, P3e): `Some` a name already cleaned
    /// (`clean_tab_name`), `None` gives the title back. In whichever space the tab is. It has the
    /// tab's persistence: a private tab's name never reaches the disk (R4).
    TabRenamed {
        id: TabId,
        name: Option<String>,
    },
    /// The person muted the tab, or let it be heard again (`tab.mute`, #6). In whichever space the
    /// tab is, and with its persistence, like `TabRenamed`.
    TabMuted {
        id: TabId,
        muted: bool,
    },
    /// The tab's life changed. `surface` is the web view the engine just created for it; with
    /// `None`, a tab that still has a view keeps its surface, and a tab that no longer has one
    /// loses it. A life with a view is normalised by the selection when applied: the selected
    /// tab becomes `Active` and any other `Background`, so an event that arrives after the
    /// person has moved on cannot leave two `Active` tabs.
    TabLife {
        id: TabId,
        life: Life,
        surface: Option<SurfaceId>,
    },
    TabHold {
        id: TabId,
        hold: Hold,
    },
    /// The tab `tab` committed a page. It names the tab so `persistence` can tell a private
    /// visit from the others.
    Visited {
        tab: TabId,
        url: SiteUrl,
        title: String,
        at: Millis,
    },
    /// The tab `tab`'s page, at `url`, has the title `title`: it goes on the page's history entry
    /// (`History::retitle`), which a `Visited` made when the page was committed, before its title
    /// was known. It names the tab so `persistence` can tell a private page from the others.
    VisitTitled {
        tab: TabId,
        url: SiteUrl,
        title: String,
    },
    ShieldPaused {
        host: String,
        paused: bool,
    },
    SettingsChanged(Settings),
    /// The OS reported how tight memory is (`tabs.memoryPressure`). The sleep timer of every
    /// later `lifecycle::tick` counts with it. It is about this run only, so it is never written.
    PressureChanged(Pressure),
    /// R5: the tab's page crashed on screen and the engine spent its one automatic reload on the
    /// view it has (`Tab::reload_spent`). Runtime only, so never written.
    TabCrashReloaded(TabId),
    /// The tab's page started or finished loading (`Tab::loading`; only a tab with a view is
    /// loading). Runtime only, so never written.
    TabLoading {
        id: TabId,
        loading: bool,
    },
    /// The site `key` has the icon `png`, fetched at `at` for the tab `tab` (a tab on that site).
    /// Its persistence is the tab's: a normal tab's icon is written, a bench tab's stays in
    /// memory (`BrowserState::icons`), and none is ever made for a private tab (R4).
    IconStored {
        tab: TabId,
        key: IconKey,
        png: Png,
        at: Millis,
    },
    /// A page of `tab` tried to open `popup` without a gesture and it was blocked: it goes on the
    /// tab's list (`Tab::blocked`, the oldest dropped past `popups::BLOCKED_CAP`). Runtime only,
    /// so never written, whatever the tab.
    PopupBlocked {
        tab: TabId,
        popup: BlockedPopup,
    },
    /// The entry `id` of `tab`'s blocked list was opened (`popup.open`): it leaves the list.
    /// Runtime only.
    PopupTaken {
        tab: TabId,
        id: PopupId,
    },
    /// The site `site` (a registrable domain) may open tabs without a gesture from now on
    /// (`Settings::popup_sites`). A settings change, so it is written. `popup.allowSite` never
    /// emits it for a private tab (R4).
    PopupSiteAllowed {
        site: String,
    },
    /// `dialog` waits on `tab` now (`Tab::dialogs`; `dialogs::push_dialog` keeps at most
    /// `DIALOG_CAP`). Runtime only, so never written, whatever the tab.
    DialogQueued {
        tab: TabId,
        dialog: Dialog,
    },
    /// The dialog `id` of `tab` was answered: it leaves the queue. Runtime only.
    DialogClosed {
        tab: TabId,
        id: DialogId,
    },
    /// The person chose **Visit anyway** for the site `site` (a registrable domain) in a tab that
    /// is `private` (or not): its certificate errors are let through for the rest of this run, in
    /// tabs of the same kind only (`BrowserState::cert_bypass`). Never written (inv §5).
    CertBypassed {
        private: bool,
        site: String,
    },
    /// A page of `tab` started the download `id` (`Downloads`). Its persistence is the tab's: a
    /// normal tab's row is written, a bench tab's stays in memory, and a private tab's is never
    /// written and goes from the list when it is over (R4). The id is remembered as written
    /// (`Downloads::written`) only for a tab that may persist.
    DownloadStarted {
        tab: TabId,
        id: DownloadId,
        entry: DownloadEntry,
    },
    /// Bytes received so far by the running download `id`. Runtime only: the row is written at
    /// its next change of state.
    DownloadProgress {
        id: DownloadId,
        done: u64,
        total: Option<u64>,
    },
    /// The running download `id` is complete, but the web engine holds its file until the person
    /// keeps or deletes it (`DownloadEntry::held`). Runtime only: a held file does not outlive the
    /// run.
    DownloadHeld {
        id: DownloadId,
        held: Held,
    },
    /// The download `id` paused, resumed, finished, failed or was cancelled. Written when its row
    /// is (`Downloads::written`); a private one leaves the list when it is over.
    DownloadChanged {
        id: DownloadId,
        state: DownloadState,
    },
    /// The row `id` left the list (`download.remove`, `download.clear`); the file stays.
    DownloadRemoved {
        id: DownloadId,
    },
    /// The person chose **Download** for a download the site `site` (a registrable domain)
    /// started without a gesture, in a tab that is `private` (or not): its downloads need no
    /// question for the rest of this run, in tabs of the same kind (`BrowserState::
    /// download_allow`). Never written.
    DownloadSiteAllowed {
        private: bool,
        site: String,
    },
    /// The person chose **Allow** on a page's camera or microphone question (#80) for the site
    /// `site` (`dialogs::capture_site`, an exact host) in a tab that is `private` (or not): it may
    /// use `what` from now on without asking. From a normal tab it goes into
    /// `Settings::camera_sites` / `microphone_sites` and is written (`Record::Settings`); from a
    /// private tab it is kept for this run only, for private tabs (`BrowserState::capture_allow`),
    /// and never written (R4).
    CaptureSiteAllowed {
        private: bool,
        what: Capture,
        site: String,
    },
    /// The person took one page out of the history (`history.remove`); `key` is its
    /// `History::key`. Written (`Record::VisitRemoved`). It belongs to no tab: the command is UI
    /// only, and a private or bench tab's page is never in the history to be removed.
    HistoryRemoved {
        key: String,
    },
    /// The person cleared the history from `since` on (`history.clear`: the last hour, the last
    /// day, or everything, `since` 0) at time `at`. Every page last visited at or after `since`
    /// goes, with the icons of the sites no page is left on and the addresses of the downloads
    /// that started at or after `since` (`BrowserState::apply`). `at` is when it happened:
    /// `BrowserState::cleared_at` keeps it, and the visit of a load that began before it is not
    /// recorded. Written (`Record::HistoryCleared`: the store erases and compacts). It belongs to
    /// no tab (see `HistoryRemoved`).
    HistoryCleared {
        since: Millis,
        at: Millis,
    },
    /// The person's bookmarks are now `tree` (`bookmark.add`, `move`, `rename`, `remove`,
    /// `newFolder`, `import`): the whole document, as the state will hold it. Written
    /// (`Record::Bookmarks`, the whole document again, the latest one wins). It belongs to no tab:
    /// the commands are UI only and refuse a private or bench tab's page (R4), so everything that
    /// reaches it is the person's own.
    BookmarksChanged(Box<BookmarkTree>),
    /// The engine started a load in the tab `id` (a navigation, reload, history move or restore
    /// that the web engine accepted) at `at`: the tab remembers it (`Tab::load_began`) until the
    /// page commits or the load ends, so a clear of the history that comes in between wins over
    /// the visit that load makes, and the tab was in use then (`Tab::last_used`). Runtime only, so never written.
    TabLoadBegan {
        id: TabId,
        at: Millis,
    },
    /// The load of the tab `id` failed before it became a page, for `why` (a wrong address, a
    /// server that is down, no network): the tab keeps the page it had and remembers the failure
    /// (`Tab::failed`) so the window can say it. `url` is the address that failed, when the web
    /// engine could read it. Runtime only, so never written, whatever the tab (R4).
    TabLoadFailed {
        id: TabId,
        url: Option<SiteUrl>,
        why: LoadFailure,
    },
    /// The tab `tab` (a reader tab, `emblem://reader?tab=<source>`) shows the reading page `html`
    /// of the page `url` that tab `source` was on: the state keeps it (`BrowserState::readers`)
    /// so the tab can sleep and wake. Runtime only, so never written, whatever the tab (R4: the
    /// page's text is in memory only, a private tab's above all). A page for a tab that is not
    /// there, or over `reader::MAX_RENDERED_BYTES`, is not kept.
    ReaderOpened {
        source: TabId,
        tab: TabId,
        url: SiteUrl,
        html: String,
    },
    /// The person hid something on `tab`'s page, whose host is `host` (the Curtain): `rule` joins
    /// the rules of that host. Its persistence is the tab's: a normal tab's rule is the person's
    /// own and is written (`Record::CurtainHost`, the whole row of the host); a private or bench
    /// tab's stays in that tab's memory (`BrowserState::curtain_tabs`), is applied to its pages on
    /// that host and goes with the tab, never written and never listed (R4).
    HiddenAdded {
        tab: TabId,
        host: String,
        rule: HiddenRule,
    },
    /// The person took the rule with `selector` off `host`'s list (`curtain.remove`). Written
    /// (`Record::CurtainHost` again; the last rule of a host deletes its row). The list shows the
    /// persisted rules only, so it belongs to no tab.
    HiddenRemoved {
        host: String,
        selector: String,
    },
    /// An element pick began on `tab` (`curtain.pick`): `BrowserState::picks` keeps it until the
    /// pick ends. Runtime only, so never written.
    PickBegan {
        tab: TabId,
        pick: PendingPick,
    },
    /// The pick on `tab` ended (an answer, Esc, a timeout, a second ⇧⌘H). One that is not there
    /// changes nothing. Runtime only.
    PickEnded {
        tab: TabId,
    },
    /// The tab `tab` floats a video (`active`) or no longer does (`Tab::pip`): picture in picture
    /// started by ⇧⌘P or by `float_on_leave`, or ended (the person closed the floating window, or
    /// pressed ⇧⌘P again, or the page committed another page). The engine also brings the flag in
    /// line with the web engine's own word just before the sleeper runs (`WebEngine::pip_active`).
    /// Only a tab with a view floats. Runtime only, so never written, whatever
    /// the tab (R4).
    PipChanged {
        tab: TabId,
        active: bool,
    },
    /// The updater moved (`update.*`): its state, whether a check or a download is in flight, and
    /// whether the daily timer is armed (`BrowserState::update`). Runtime only, so never written: a staged update is on disk.
    UpdateChanged {
        state: UpdateState,
        busy: bool,
        /// The daily check's timer is armed (`update.start` ran): it is never armed twice.
        scheduled: bool,
    },
    /// The sidebar was folded away (`true`) or brought back (`false`): `window.toggleSidebar`, and
    /// the commands that give the keyboard to the address field, which lives in the sidebar
    /// (`field.focus`, a blank tab from the window). It is about this window in this run, so it
    /// is never written (`BrowserState::sidebar_folded`).
    SidebarFolded(bool),
    /// The page of tab `id` is shown at `permille` thousandths (page zoom, `zoom::stepped`): 1000 is
    /// actual size. Runtime only: a tab's zoom is never written, its site's is (`SiteZoomed`).
    TabZoomed {
        id: TabId,
        permille: u16,
    },
    /// Tab `tab`, on the site `host`, zoomed it to `permille` at `at`: the site is at that level from
    /// now on; 1000 forgets it. **Written like any event about its tab** (#9): for a private or a
    /// bench tab it is `Never`, and the state does not take it either (R4).
    SiteZoomed {
        tab: TabId,
        host: String,
        permille: u16,
        at: Millis,
    },
    /// The site `host` is no longer remembered as zoomed: taken off the list in Settings
    /// (`zoom.remove`), or it made room for another (`zoom::Zoom::to_make_room`). It is about the
    /// person's list, not a tab, so it is always written: the row goes.
    SiteZoomForgotten {
        host: String,
    },
    /// No site is remembered as zoomed any more (`zoom.clear`): every row goes, and the file is
    /// compacted.
    SiteZoomsCleared,
    /// A space was made (`space.new`): it joins the list, after the others. The profile's whole
    /// list of spaces is written (`Record::Spaces`). Applied by S1.
    SpaceAdded {
        space: Space,
    },
    /// The space `space` is called `name` now (already checked by `spaces::clean_name`). Written
    /// with the whole list of spaces.
    SpaceRenamed {
        space: SpaceId,
        name: String,
    },
    /// The space `space` has the icon `icon` now (already checked by `spaces::valid_icon`).
    /// Written with the whole list of spaces.
    SpaceIconSet {
        space: SpaceId,
        icon: String,
    },
    /// The space `space` has the accent colour `accent` now (`SPACE_ACCENT_NAMES`, 0 to 7; one above
    /// 7 is applied as 7). Written with the whole list of spaces.
    SpaceAccentSet {
        space: SpaceId,
        accent: u8,
    },
    /// The space `space` has New Tab sites of its own now: `sites`, pinned and dismissed (cleaned
    /// and capped as they are applied; an empty set is one too). Written with the whole list of
    /// spaces.
    SpaceNewTabSet {
        space: SpaceId,
        sites: NewTabSites,
    },
    /// The space `space` moved to index `to` of the list. Written with the whole list of spaces.
    SpaceMoved {
        space: SpaceId,
        to: usize,
    },
    /// The space `space` was deleted, with its tabs (they are not reopenable). Written with the
    /// whole list of spaces.
    SpaceRemoved {
        space: SpaceId,
    },
    /// The person went to the space `space`: its strip is the current one now and the leaving
    /// space's is parked. Written (the list says which space is current), so the next launch
    /// opens it.
    SpaceEntered {
        space: SpaceId,
    },
    /// The tab `tab` moved to the end of the strip of the space `space`, without going there.
    /// Written with the session of the whole state (the tabs of every space are in it), unless the
    /// tab is a bench tab; a private tab never moves.
    TabMovedToSpace {
        tab: TabId,
        space: SpaceId,
    },
    /// A profile was made (`profile.new`). The world's whole list of profiles is written
    /// (`Record::Profiles`). Applied by S3.
    ProfileAdded {
        profile: Profile,
    },
    /// The profile `profile` is called `name` now. Written with the whole list of profiles.
    ProfileRenamed {
        profile: ProfileId,
        name: String,
    },
    /// The profile `profile` was deleted, with its folder. Written with the whole list of
    /// profiles.
    ProfileRemoved {
        profile: ProfileId,
    },
    /// The person went to the profile `profile`: the state is that profile's now. Written (the
    /// list says which profile is current), so the next launch opens it.
    ProfileSwitched {
        profile: ProfileId,
    },
    /// The saved sign-ins' metadata (P4): `state.vault.index`. Runtime only.
    VaultIndexLoaded {
        entries: Vec<Kept>,
    },
    /// The offer list opened (or moved) under a sign-in field. Runtime only.
    VaultOfferShown {
        offer: OfferShown,
    },
    /// The offer list of `tab` closed. Runtime only.
    VaultOfferClosed {
        tab: TabId,
    },
    /// The sign-in tracker after a step, whole (it holds no secret). Runtime only.
    VaultSignIn {
        tracker: signin::Tracker,
    },
    /// The save prompt opened on its tab. Runtime only.
    VaultPromptShown {
        prompt: SavePrompt,
    },
    /// The save prompt of `tab` closed. Runtime only.
    VaultPromptClosed {
        tab: TabId,
    },
    /// The person said Never for `site` (`Site::text`): written with the whole list
    /// (`Record::VaultNever`, the world file).
    VaultNeverAdded {
        site: String,
    },
    /// `site` left the Never list: written with the whole list.
    VaultNeverRemoved {
        site: String,
    },
    /// The `passwords` flag went off: the index, the offer, the prompt and the tracker are dropped.
    /// Runtime only.
    VaultOff,
    /// Split view (#28): `left` and `right` are a pair now, shown side by side at an even split.
    /// Written with the session (the pair is saved with its space), unless a page is private.
    SplitMade {
        left: TabId,
        right: TabId,
    },
    /// The pair `tab` was in is two plain tabs again. Written with the session.
    SplitSeparated {
        tab: TabId,
    },
    /// The two pages of the pair `tab` is in changed sides. Written with the session.
    SplitSwapped {
        tab: TabId,
    },
    /// The pair `tab` is in flipped axis (`Columns` ↔ `Rows`). Written with the session.
    SplitRotated {
        tab: TabId,
    },
    /// The left page of the pair `tab` is in takes `permille` thousandths of the width now
    /// (clamped to `PAIR_MIN ..= PAIR_MAX`). Written with the session.
    SplitResized {
        tab: TabId,
        permille: u16,
    },
    /// A window opened in front (#29), with no tab yet, showing `space`. Written with the session, as
    /// every window event is: the session holds all the windows.
    WindowOpened {
        id: WindowId,
        space: SpaceId,
        frame: Option<WindowFrame>,
    },
    /// The person went to the window `id`: it is in front now. No tab's life changes. Written with
    /// the session (it says which window was in front).
    WindowFocused {
        id: WindowId,
    },
    /// The window `id` is gone. Its tabs closed before this (`TabClosed`). `kept` is what
    /// `window.reopen` brings back, with no private tab in it (R4): this run only.
    WindowClosed {
        id: WindowId,
        #[serde(skip)]
        kept: Option<Box<SessionWindow>>,
    },
    /// The window `id` is at `frame` now.
    WindowFramed {
        id: WindowId,
        frame: WindowFrame,
    },
    /// The tab `tab` went to the end of the strip the window `window` shows, with its page and its
    /// view. Written with the session, unless the tab is private or a bench tab.
    TabMovedToWindow {
        tab: TabId,
        window: WindowId,
    },
    /// The last closed window came back (`window.reopen`): it is not on the list any more. Runtime
    /// only.
    ClosedWindowTaken,
    /// Saved windows that were not opened at the restore (`Windows::dormant`): written back with
    /// every session from now on. Runtime only.
    WindowsKept {
        #[serde(skip)]
        dormant: Vec<SessionWindow>,
    },
}

impl Event {
    /// The tab whose strip this event changes, or whose place decides what it does: with several
    /// windows (#29) `BrowserState::apply` applies the event in that tab's window. `None` for the
    /// others: they find their tab wherever it is, or are about no tab.
    pub fn strip_tab(&self) -> Option<TabId> {
        match self {
            // Beside the page that opened it.
            Event::TabOpened(tab) => tab.opener,
            Event::TabClosed(id)
            | Event::TabSelected { id, .. }
            | Event::TabMoved { id, .. }
            | Event::TabPinned { id, .. }
            | Event::TabMovedToSpace { tab: id, .. }
            | Event::SplitMade { left: id, .. }
            | Event::SplitSeparated { tab: id }
            | Event::SplitSwapped { tab: id }
            | Event::SplitRotated { tab: id }
            | Event::SplitResized { tab: id, .. } => Some(*id),
            _ => None,
        }
    }

    /// Whether the store may write this event (R4). An event about a tab (`IconStored` and
    /// `TabMovedToSpace` too) takes the answer from that tab, wherever it is: in the current space's
    /// strip or in a parked one (`BrowserState::find_tab`); `SettingsChanged`, `ShieldPaused`,
    /// `PopupSiteAllowed`, `HistoryRemoved` and `HistoryCleared` are `Always` (the last two belong to
    /// the person, not to a tab), and so are the eleven other events of spaces and profiles (`Space*`,
    /// `Profile*`: they write the lists, which hold no tab; `SpaceEntered` and `SpaceRemoved` also
    /// leave the session, see `Persisted::companion`; a private tab is never moved, and what a space
    /// holds of one is in memory only); `PressureChanged`, `TabCrashReloaded`, `TabLoading`,
    /// `TabLoadBegan`, `TabLoadFailed`, `PopupBlocked` and `PopupTaken`, `DialogQueued`, `DialogClosed`,
    /// `ReaderOpened`, `PickBegan`, `PickEnded`, `PipChanged`, `UpdateChanged`, `SidebarFolded`,
    /// `TabZoomed` and `CertBypassed` are `Never` (they belong to this run); `SiteZoomForgotten` and
    /// `SiteZoomsCleared` only take rows away and are `Always`, like `HiddenRemoved`. An event
    /// about a tab the state does not know is `Never`, so a mistake can only lose a write, not leak
    /// a private tab. The windows' own events (#29) are `Always` too: what they write is the session,
    /// which leaves private and bench tabs out.
    ///
    /// The engine asks after it has applied the event, so a tab that was just closed is looked
    /// up in the closed list too (`Strip::find`), of whichever space it was in.
    pub fn persistence(&self, state: &BrowserState) -> Persistence {
        let of_tab = |id: &TabId| {
            state
                .find_tab(*id)
                .map_or(Persistence::Never, Tab::persistence)
        };
        match self {
            Event::TabOpened(tab) => tab.persistence(),
            // A normal tab's **Allow** is a settings change; a private tab's stays in this run.
            Event::CaptureSiteAllowed { private: true, .. } => Persistence::Never,
            Event::CaptureSiteAllowed { private: false, .. } => Persistence::Always,
            Event::SettingsChanged(_)
            | Event::ShieldPaused { .. }
            | Event::PopupSiteAllowed { .. }
            | Event::HistoryRemoved { .. }
            | Event::HistoryCleared { .. }
            | Event::BookmarksChanged(_)
            | Event::HiddenRemoved { .. }
            | Event::SiteZoomForgotten { .. }
            | Event::SiteZoomsCleared
            | Event::SpaceAdded { .. }
            | Event::SpaceRenamed { .. }
            | Event::SpaceIconSet { .. }
            | Event::SpaceAccentSet { .. }
            | Event::SpaceNewTabSet { .. }
            | Event::SpaceMoved { .. }
            | Event::SpaceRemoved { .. }
            | Event::SpaceEntered { .. }
            | Event::WindowOpened { .. }
            | Event::WindowFocused { .. }
            | Event::WindowClosed { .. }
            | Event::WindowFramed { .. }
            | Event::ProfileAdded { .. }
            | Event::ProfileRenamed { .. }
            | Event::ProfileRemoved { .. }
            | Event::ProfileSwitched { .. }
            | Event::VaultNeverAdded { .. }
            | Event::VaultNeverRemoved { .. } => Persistence::Always,
            Event::PressureChanged(_)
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
            | Event::WindowsKept { .. } => Persistence::Never,
            Event::TabClosed(id)
            | Event::TabSelected { id, .. }
            | Event::TabMoved { id, .. }
            | Event::TabPinned { id, .. }
            | Event::TabNavigated { id, .. }
            | Event::TabTitle { id, .. }
            | Event::TabRenamed { id, .. }
            | Event::TabMuted { id, .. }
            | Event::TabLife { id, .. }
            | Event::TabHold { id, .. }
            | Event::Visited { tab: id, .. }
            | Event::VisitTitled { tab: id, .. }
            | Event::IconStored { tab: id, .. }
            | Event::HiddenAdded { tab: id, .. }
            | Event::SiteZoomed { tab: id, .. }
            | Event::TabMovedToSpace { tab: id, .. }
            | Event::TabMovedToWindow { tab: id, .. }
            | Event::DownloadStarted { tab: id, .. }
            | Event::SplitSeparated { tab: id }
            | Event::SplitSwapped { tab: id }
            | Event::SplitRotated { tab: id }
            | Event::SplitResized { tab: id, .. } => of_tab(id),
            // A pair's two pages are both private or both not while it holds; asking both means a
            // private page can never make a pair written (R4).
            Event::SplitMade { left, right } => match (of_tab(left), of_tab(right)) {
                (Persistence::Always, Persistence::Always) => Persistence::Always,
                _ => Persistence::Never,
            },
            Event::DownloadProgress { .. } | Event::DownloadHeld { .. } => Persistence::Never,
            Event::DownloadChanged { id, .. } | Event::DownloadRemoved { id } => {
                if state.downloads.written.contains(id) {
                    Persistence::Always
                } else {
                    Persistence::Never
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::TabOrigin;
    use crate::tabs::fixtures::*;

    /// Tab 1 is a user tab, 2 is private, 3 is a bench tab; all Background.
    fn state() -> BrowserState {
        let mut private = tab(2, Life::Background, 0);
        private.private = true;
        let mut bench = tab(3, Life::Background, 0);
        bench.origin = TabOrigin::Bench;
        BrowserState {
            strip: strip(vec![tab(1, Life::Active, 0), private, bench], Some(1)),
            ..BrowserState::default()
        }
    }

    /// Every event that names a tab, for the tab `id`.
    fn about(id: u64) -> Vec<Event> {
        let id = TabId(id);
        vec![
            Event::TabClosed(id),
            Event::TabSelected { id, at: Millis(5) },
            Event::TabMoved { id, to: 0 },
            Event::TabPinned { id, pinned: true },
            Event::TabNavigated {
                id,
                url: url("https://example.com/"),
            },
            Event::TabTitle {
                id,
                title: "t".to_owned(),
            },
            Event::TabRenamed {
                id,
                name: Some("n".to_owned()),
            },
            Event::TabMuted { id, muted: true },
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
                url: url("https://example.com/"),
                title: "t".to_owned(),
                at: Millis(5),
            },
            Event::VisitTitled {
                tab: id,
                url: url("https://example.com/"),
                title: "t".to_owned(),
            },
            Event::IconStored {
                tab: id,
                key: crate::IconKey::of(&url("https://example.com/")).unwrap(),
                png: crate::icons::test_png(),
                at: Millis(5),
            },
            Event::DownloadStarted {
                tab: id,
                id: emblem_primitives::DownloadId(id.0),
                entry: download_entry(),
            },
            Event::HiddenAdded {
                tab: id,
                host: "example.com".to_owned(),
                rule: crate::curtain::HiddenRule {
                    selector: "#ad".to_owned(),
                    label: "div Ad".to_owned(),
                    at: Millis(5),
                },
            },
            Event::SiteZoomed {
                tab: id,
                host: "example.com".to_owned(),
                permille: 1100,
                at: Millis(5),
            },
        ]
    }

    #[test]
    fn split_events_are_written_by_their_pages_or_never() {
        // Tab 1 is a user tab, 2 private, 3 bench (`state()`); 99 is unknown.
        let st = state();
        let made = |l, r| Event::SplitMade {
            left: TabId(l),
            right: TabId(r),
        };
        let about = |id: u64| {
            let tab = TabId(id);
            [
                Event::SplitSeparated { tab },
                Event::SplitSwapped { tab },
                Event::SplitRotated { tab },
                Event::SplitResized { tab, permille: 300 },
            ]
        };
        let mut user = tab(4, Life::Background, 0);
        user.url = Some(url("https://example.org/"));
        let mut st_two = st.clone();
        st_two.strip.tabs.push(user);
        assert_eq!(made(1, 4).persistence(&st_two), Persistence::Always);
        for e in about(1) {
            assert_eq!(e.persistence(&st), Persistence::Always, "{e:?}");
        }
        // A private or a bench page, on either side, or an unknown tab: never written.
        for (l, r) in [(1, 2), (2, 1), (2, 2), (1, 3), (3, 1), (1, 99), (99, 1)] {
            assert_eq!(made(l, r).persistence(&st), Persistence::Never, "{l} {r}");
        }
        for id in [2, 3, 99] {
            for e in about(id) {
                assert_eq!(e.persistence(&st), Persistence::Never, "{e:?}");
            }
        }
    }

    #[test]
    fn curtain_events_are_written_by_the_tab_or_never() {
        use crate::curtain::PendingPick;
        let st = state();
        // A removal is the person's own: the list shows persisted rules only, so there is no tab.
        let removed = Event::HiddenRemoved {
            host: "example.com".to_owned(),
            selector: "#ad".to_owned(),
        };
        assert_eq!(removed.persistence(&st), Persistence::Always);
        assert_eq!(
            removed.persistence(&BrowserState::default()),
            Persistence::Always
        );
        // A pick in progress is this run's only, whatever the tab.
        for tab in [1, 2, 3, 99] {
            let began = Event::PickBegan {
                tab: TabId(tab),
                pick: PendingPick {
                    token: emblem_primitives::ReplyId(7),
                    host: "example.com".to_owned(),
                    navs: 0,
                },
            };
            assert_eq!(began.persistence(&st), Persistence::Never, "{tab}");
            let ended = Event::PickEnded { tab: TabId(tab) };
            assert_eq!(ended.persistence(&st), Persistence::Never, "{tab}");
        }
        // A rule from a tab the state does not know is never written.
        let unknown = about(99);
        assert!(
            unknown
                .iter()
                .all(|e| e.persistence(&st) == Persistence::Never)
        );
        let json = serde_json::to_string(&removed).unwrap();
        assert_eq!(
            serde_json::from_str::<Event>(&json).unwrap(),
            removed,
            "{json}"
        );
    }

    #[test]
    fn a_private_tabs_rename_is_never_written() {
        // R4: the name of a private (or bench) tab stays in memory; a user tab's is written.
        let st = state();
        let rename = |id| Event::TabRenamed {
            id: TabId(id),
            name: Some("n".to_owned()),
        };
        assert_eq!(rename(1).persistence(&st), Persistence::Always);
        assert_eq!(rename(2).persistence(&st), Persistence::Never);
        assert_eq!(rename(3).persistence(&st), Persistence::Never);
        assert_eq!(rename(99).persistence(&st), Persistence::Never);
        let json = serde_json::to_string(&rename(1)).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), rename(1));
    }

    #[test]
    fn the_updaters_state_is_this_runs_only() {
        // Nothing of the updater is written: the staged update is on disk and the next launch finds
        // it; the state (a check, an offer, a failure) is not worth keeping.
        let st = state();
        for update in [
            crate::update::UpdateState::Idle,
            crate::update::UpdateState::Checking,
            crate::update::UpdateState::Staged {
                version: "0.1.1".to_owned(),
                build: 1_001,
            },
            crate::update::UpdateState::Failed {
                step: crate::update::UpdateStep::Check,
                why: crate::update::UpdateFailure::BadSignature,
            },
        ] {
            let e = Event::UpdateChanged {
                state: update,
                busy: true,
                scheduled: false,
            };
            assert_eq!(e.persistence(&st), Persistence::Never);
            let json = serde_json::to_string(&e).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), e, "{json}");
        }
    }

    #[test]
    fn a_floating_video_is_this_runs_only_whatever_the_tab() {
        // R4 holds trivially: whether a tab floats a video is never written, private or not.
        let st = state();
        for tab in [1, 2, 3, 99] {
            for active in [true, false] {
                let e = Event::PipChanged {
                    tab: TabId(tab),
                    active,
                };
                assert_eq!(e.persistence(&st), Persistence::Never, "{tab} {active}");
                let json = serde_json::to_string(&e).unwrap();
                assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), e, "{json}");
            }
        }
    }

    #[test]
    fn the_sidebars_fold_is_this_runs_only_whatever_the_state() {
        // R4 holds trivially: whether the sidebar is folded is a fact about this window in this
        // run, never written, with a private tab selected or with no tab at all.
        let mut with_private = state();
        with_private.strip.select(TabId(2));
        for st in [state(), with_private, BrowserState::default()] {
            for folded in [true, false] {
                let e = Event::SidebarFolded(folded);
                assert_eq!(e.persistence(&st), Persistence::Never, "{folded}");
                let json = serde_json::to_string(&e).unwrap();
                assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), e, "{json}");
            }
        }
    }

    #[test]
    fn a_tabs_zoom_is_this_runs_only_and_a_sites_is_written_for_a_normal_tab_only() {
        let st = state();
        let wire = |e: &Event| {
            let json = serde_json::to_string(e).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), *e, "{json}");
        };
        // Tab 1 is the person's; 2 is private, 3 the bench's, 99 is not there (R4).
        for (tab, site) in [
            (1, Persistence::Always),
            (2, Persistence::Never),
            (3, Persistence::Never),
            (99, Persistence::Never),
        ] {
            let e = Event::TabZoomed {
                id: TabId(tab),
                permille: 1210,
            };
            assert_eq!(e.persistence(&st), Persistence::Never, "{tab}");
            wire(&e);
            let e = Event::SiteZoomed {
                tab: TabId(tab),
                host: "a.example".to_owned(),
                permille: 1500,
                at: Millis(5),
            };
            assert_eq!(e.persistence(&st), site, "{tab}");
            wire(&e);
        }
        // What only takes rows away is about the person's list, not a tab.
        for e in [
            Event::SiteZoomForgotten {
                host: "a.example".to_owned(),
            },
            Event::SiteZoomsCleared,
        ] {
            assert_eq!(e.persistence(&st), Persistence::Always);
            wire(&e);
        }
    }

    fn download_entry() -> DownloadEntry {
        DownloadEntry {
            name: "f.bin".to_owned(),
            from: Some(url("https://example.com/f.bin")),
            path: "/d/f.bin".to_owned(),
            at: Millis(5),
            state: DownloadState::Running,
            done: 0,
            total: Some(10),
            private: false,
            no_pause: false,
            held: None,
        }
    }

    #[test]
    fn download_events_are_written_only_for_a_download_of_a_tab_that_persists() {
        use emblem_primitives::DownloadId;
        let mut st = state();
        for tab in [1, 2, 3] {
            st.apply(&Event::DownloadStarted {
                tab: TabId(tab),
                id: DownloadId(tab),
                entry: download_entry(),
            });
        }
        assert_eq!(
            st.downloads.written.iter().map(|d| d.0).collect::<Vec<_>>(),
            [1]
        );
        for id in [1, 2, 3, 99] {
            let want = if id == 1 {
                Persistence::Always
            } else {
                Persistence::Never
            };
            let changed = Event::DownloadChanged {
                id: DownloadId(id),
                state: DownloadState::Paused,
            };
            assert_eq!(changed.persistence(&st), want, "{id}");
            let removed = Event::DownloadRemoved { id: DownloadId(id) };
            assert_eq!(removed.persistence(&st), want, "{id}");
            let progress = Event::DownloadProgress {
                id: DownloadId(id),
                done: 1,
                total: None,
            };
            assert_eq!(progress.persistence(&st), Persistence::Never, "{id}");
            let held = Event::DownloadHeld {
                id: DownloadId(id),
                held: Held { tab: None },
            };
            assert_eq!(held.persistence(&st), Persistence::Never, "{id}");
        }
        // Removed: still written as a removal.
        st.apply(&Event::DownloadRemoved { id: DownloadId(1) });
        assert_eq!(
            Event::DownloadRemoved { id: DownloadId(1) }.persistence(&st),
            Persistence::Always
        );
    }

    #[test]
    fn history_events_are_always_written_and_belong_to_no_tab() {
        // The history is the person's, not a tab's: the commands are UI only, and nothing from a
        // private or bench tab is in it to remove.
        let st = state();
        let removed = Event::HistoryRemoved {
            key: "https://example.com/".to_owned(),
        };
        let cleared = Event::HistoryCleared {
            since: Millis(0),
            at: Millis(5),
        };
        for e in [removed, cleared] {
            assert_eq!(e.persistence(&st), Persistence::Always, "{e:?}");
            assert_eq!(e.persistence(&BrowserState::default()), Persistence::Always);
        }
        // The stamp of a load is about this run only.
        for tab in [1, 2, 3, 99] {
            let began = Event::TabLoadBegan {
                id: TabId(tab),
                at: Millis(5),
            };
            assert_eq!(began.persistence(&st), Persistence::Never, "{tab}");
            // So is a failed load, whose address never reaches the disk (R4), whatever the tab.
            let failed = Event::TabLoadFailed {
                id: TabId(tab),
                url: Some(url("https://user:pass@example.com/p?q=1")),
                why: LoadFailure::Refused,
            };
            assert_eq!(failed.persistence(&st), Persistence::Never, "{tab}");
        }
    }

    #[test]
    fn bookmark_changes_are_always_written_and_belong_to_no_tab() {
        // Bookmarks are the person's own, not a tab's: the commands are UI only and refuse a
        // private or bench tab's page, so whatever reaches this event may be kept.
        let mut tree = crate::BookmarkTree::new();
        tree.add(crate::BookmarkTree::BAR, "A", &url("https://a.example/"))
            .unwrap();
        let e = Event::BookmarksChanged(Box::new(tree));
        assert_eq!(e.persistence(&state()), Persistence::Always);
        assert_eq!(e.persistence(&BrowserState::default()), Persistence::Always);
        let json = serde_json::to_string(&e).unwrap();
        assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), e, "{json}");
    }

    #[test]
    fn tab_events_take_their_persistence_from_the_tab() {
        let st = state();
        for e in about(1) {
            assert_eq!(e.persistence(&st), Persistence::Always, "{e:?}");
        }
        for private_or_bench in [2, 3] {
            for e in about(private_or_bench) {
                assert_eq!(e.persistence(&st), Persistence::Never, "{e:?}");
            }
        }
    }

    #[test]
    fn visited_from_a_private_or_bench_tab_is_never() {
        let st = state();
        let visit = |tab: u64| Event::Visited {
            tab: TabId(tab),
            url: url("https://private-marker.test/"),
            title: "secret".to_owned(),
            at: Millis(1),
        };
        assert_eq!(visit(1).persistence(&st), Persistence::Always);
        assert_eq!(visit(2).persistence(&st), Persistence::Never);
        assert_eq!(visit(3).persistence(&st), Persistence::Never);
    }

    #[test]
    fn tab_opened_carries_its_own_persistence() {
        // The state does not know the tab yet when the event is judged.
        let st = BrowserState::default();
        let user = tab(5, Life::Record, 0);
        let mut private = tab(6, Life::Record, 0);
        private.private = true;
        let mut bench = tab(7, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        assert_eq!(Event::TabOpened(user).persistence(&st), Persistence::Always);
        assert_eq!(
            Event::TabOpened(private).persistence(&st),
            Persistence::Never
        );
        assert_eq!(Event::TabOpened(bench).persistence(&st), Persistence::Never);
    }

    #[test]
    fn settings_and_shield_events_are_always() {
        let st = state();
        let e = Event::SettingsChanged(Settings::default());
        assert_eq!(e.persistence(&st), Persistence::Always);
        let e = Event::ShieldPaused {
            host: "a.com".to_owned(),
            paused: true,
        };
        assert_eq!(e.persistence(&st), Persistence::Always);
    }

    #[test]
    fn crash_reloaded_is_never_even_for_a_user_tab() {
        let st = state();
        for id in [1, 2, 3, 99] {
            assert_eq!(
                Event::TabCrashReloaded(TabId(id)).persistence(&st),
                Persistence::Never
            );
        }
    }

    #[test]
    fn tab_loading_is_never_even_for_a_user_tab() {
        let st = state();
        for id in [1, 2, 3, 99] {
            for loading in [true, false] {
                assert_eq!(
                    Event::TabLoading {
                        id: TabId(id),
                        loading
                    }
                    .persistence(&st),
                    Persistence::Never
                );
            }
        }
    }

    #[test]
    fn visit_titled_from_a_private_or_bench_tab_is_never() {
        let st = state();
        let titled = |tab: u64| Event::VisitTitled {
            tab: TabId(tab),
            url: url("https://private-marker.test/"),
            title: "secret".to_owned(),
        };
        assert_eq!(titled(1).persistence(&st), Persistence::Always);
        assert_eq!(titled(2).persistence(&st), Persistence::Never);
        assert_eq!(titled(3).persistence(&st), Persistence::Never);
        assert_eq!(titled(99).persistence(&st), Persistence::Never);
    }

    #[test]
    fn pressure_changed_is_never() {
        let st = state();
        for p in [Pressure::Normal, Pressure::Warning, Pressure::Critical] {
            assert_eq!(
                Event::PressureChanged(p).persistence(&st),
                Persistence::Never
            );
        }
    }

    #[test]
    fn an_event_about_an_unknown_tab_is_never() {
        let st = state();
        for e in about(99) {
            assert_eq!(e.persistence(&st), Persistence::Never, "{e:?}");
        }
    }

    #[test]
    fn tab_closed_is_judged_right_after_it_is_applied() {
        // The engine applies the event first and asks afterwards.
        let mut st = state();
        let closed_user = Event::TabClosed(TabId(1));
        let closed_private = Event::TabClosed(TabId(2));
        let closed_bench = Event::TabClosed(TabId(3));
        for e in [&closed_user, &closed_private, &closed_bench] {
            st.apply(e);
        }
        assert_eq!(closed_user.persistence(&st), Persistence::Always);
        assert_eq!(closed_private.persistence(&st), Persistence::Never);
        assert_eq!(closed_bench.persistence(&st), Persistence::Never);
    }

    /// The thirteen events of spaces and profiles, with values that mean something.
    fn space_and_profile_events() -> Vec<Event> {
        use crate::{Profile, Space};
        use emblem_primitives::{ProfileId, SpaceId};
        let space = SpaceId::from_raw(2);
        vec![
            Event::SpaceAdded {
                space: Space {
                    id: space,
                    name: "Work".to_owned(),
                    icon: "💼".to_owned(),
                    shares_sign_ins: false,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
            },
            Event::SpaceRenamed {
                space,
                name: "Job".to_owned(),
            },
            Event::SpaceIconSet {
                space,
                icon: "🚀".to_owned(),
            },
            Event::SpaceAccentSet { space, accent: 3 },
            Event::SpaceNewTabSet {
                space,
                sites: NewTabSites::default(),
            },
            Event::SpaceMoved { space, to: 0 },
            Event::SpaceRemoved { space },
            Event::SpaceEntered { space },
            Event::TabMovedToSpace {
                tab: TabId(1),
                space,
            },
            Event::ProfileAdded {
                profile: Profile {
                    id: ProfileId::parse("p2").unwrap(),
                    name: "School".to_owned(),
                },
            },
            Event::ProfileRenamed {
                profile: ProfileId::parse("p2").unwrap(),
                name: "Uni".to_owned(),
            },
            Event::ProfileRemoved {
                profile: ProfileId::parse("p2").unwrap(),
            },
            Event::ProfileSwitched {
                profile: ProfileId::parse("p2").unwrap(),
            },
        ]
    }

    #[test]
    fn space_and_profile_events_are_the_persons_own_and_always_written() {
        // They belong to the profile, not to a tab: whichever tabs the state has. (A tab that
        // moves is the one exception: it takes its persistence from the tab, see below.)
        for st in [state(), BrowserState::default()] {
            for e in space_and_profile_events() {
                if matches!(e, Event::TabMovedToSpace { .. }) {
                    continue;
                }
                assert_eq!(e.persistence(&st), Persistence::Always, "{e:?}");
            }
        }
        assert_eq!(space_and_profile_events().len(), 13);
    }

    #[test]
    fn a_tab_that_moved_to_a_space_is_written_with_its_own_persistence() {
        // The session of the whole state holds the tab (in its new space), so a private or bench tab
        // leaves nothing (R4: the command refuses a private one, the event is Never as well), and a
        // tab the state does not know is Never.
        let mut st = state();
        let space = emblem_primitives::SpaceId::from_raw(2);
        st.spaces = crate::Spaces::from_parts(
            vec![
                crate::Space {
                    id: emblem_primitives::SpaceId::FIRST,
                    name: "Personal".to_owned(),
                    icon: "🏠".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
                crate::Space {
                    id: space,
                    name: "Work".to_owned(),
                    icon: "💼".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
            ],
            emblem_primitives::SpaceId::FIRST,
        );
        let moved = |tab| Event::TabMovedToSpace {
            tab: TabId(tab),
            space,
        };
        for (tab, want) in [
            (1, Persistence::Always),
            (2, Persistence::Never),
            (3, Persistence::Never),
            (99, Persistence::Never),
        ] {
            let e = moved(tab);
            st.apply(&e);
            assert_eq!(e.persistence(&st), want, "{tab}");
        }
    }

    #[test]
    fn an_event_about_a_tab_in_a_parked_strip_takes_its_persistence_from_that_tab() {
        // A lost write, never a leak: before, a parked tab was an unknown tab, so `Never`.
        let mut st = state();
        let space = emblem_primitives::SpaceId::from_raw(2);
        let mut parked_private = tab(12, Life::Background, 0);
        parked_private.private = true;
        let mut parked_bench = tab(13, Life::Background, 0);
        parked_bench.origin = TabOrigin::Bench;
        st.parked.insert(
            space,
            strip(
                vec![tab(11, Life::Background, 0), parked_private, parked_bench],
                Some(11),
            ),
        );
        for (tab, want) in [
            (11, Persistence::Always),
            (12, Persistence::Never),
            (13, Persistence::Never),
        ] {
            for e in about(tab) {
                assert_eq!(e.persistence(&st), want, "{tab}: {e:?}");
            }
        }
        // And the same for a parked tab that was just closed (it is in that strip's closed list).
        let closed = Event::TabClosed(TabId(11));
        st.apply(&closed);
        assert_eq!(closed.persistence(&st), Persistence::Always);
        let closed = Event::TabClosed(TabId(12));
        st.apply(&closed);
        assert_eq!(closed.persistence(&st), Persistence::Never);
    }

    #[test]
    fn space_and_profile_events_round_trip_through_json() {
        for e in space_and_profile_events() {
            let json = serde_json::to_string(&e).unwrap();
            assert_eq!(serde_json::from_str::<Event>(&json).unwrap(), e, "{json}");
        }
        // A profile id that is no id does not come back from a file or a socket.
        let bad = r#"{"ProfileSwitched":{"profile":"../x"}}"#;
        assert!(serde_json::from_str::<Event>(bad).is_err());
    }

    #[test]
    fn profile_events_change_nothing_until_their_task_implements_them() {
        // Task 0 landed the shapes; S1 gave the space events their `apply`, S3 gives the profile
        // events theirs.
        let mut st = state();
        let before = st.clone();
        for e in space_and_profile_events() {
            if matches!(
                e,
                Event::ProfileAdded { .. }
                    | Event::ProfileRenamed { .. }
                    | Event::ProfileRemoved { .. }
                    | Event::ProfileSwitched { .. }
            ) {
                st.apply(&e);
            }
        }
        assert_eq!(st.spaces, before.spaces);
        // The profile that was added and removed again leaves the list as it was, and its id
        // behind in the mark (it is not made again).
        assert_eq!(st.profiles.list(), before.profiles.list());
        assert_eq!(st.profiles.current(), before.profiles.current());
        assert!(st.profiles.next_number() >= before.profiles.next_number());
        assert_eq!(st.strip, before.strip);
        assert_eq!(st.parked, before.parked);
    }

    #[test]
    fn events_round_trip_through_json() {
        let mut t = tab(4, Life::Sleeping, 77);
        t.url = Some(url("https://example.com/x"));
        let mut events = vec![
            Event::TabOpened(t),
            Event::SettingsChanged(Settings::default()),
            Event::ShieldPaused {
                host: "a.com".to_owned(),
                paused: false,
            },
            Event::PressureChanged(Pressure::Critical),
            Event::TabCrashReloaded(TabId(4)),
            Event::TabLoading {
                id: TabId(4),
                loading: true,
            },
            Event::TabLoadFailed {
                id: TabId(4),
                url: None,
                why: LoadFailure::Offline,
            },
        ];
        events.extend(about(4));
        for e in events {
            let json = serde_json::to_string(&e).unwrap();
            let back: Event = serde_json::from_str(&json).unwrap();
            assert_eq!(back, e, "{json}");
        }
    }

    #[test]
    fn a_readers_page_is_never_written_whatever_the_tab() {
        let st = state();
        for tab in [1, 2, 3, 99] {
            let e = Event::ReaderOpened {
                source: TabId(1),
                tab: TabId(tab),
                url: url("https://example.com/"),
                html: "<p>x</p>".to_owned(),
            };
            assert_eq!(e.persistence(&st), Persistence::Never, "{tab}");
        }
    }
}
