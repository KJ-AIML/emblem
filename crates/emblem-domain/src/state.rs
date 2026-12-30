//! `BrowserState`: everything the domain knows right now, and how an `Event` changes it.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

use emblem_blueprint::{NewTabSettings, Settings};
use emblem_primitives::{IdGen, Millis, SpaceId, TabId, WindowId};

use crate::Persistence;
use crate::bookmarks::{BookmarkId, BookmarkTree, page_to_keep};
use crate::browser_windows::Windows;
use crate::curtain::{Curtain, PendingPick};
use crate::dialogs::{self, Capture, Device, Dialog};
use crate::downloads::{DownloadEntry, DownloadState, Downloads};
use crate::events::Event;
use crate::history::History;
use crate::icons::{self, IconKey, IconRecency, Png};
use crate::popups;
use crate::profiles::Profiles;
use crate::reader::Readers;
use crate::shield::Rule;
use crate::spaces::Spaces;
use crate::tabs::{Life, LoadFailed, OnScreen, Pressure, Strip, Tab, TabPair};
use crate::update::UpdateRuntime;
use crate::vault::{self, VaultState};
use crate::zoom::Zoom;

/// What the window shows of a second space while the `spaces` flag is off
/// (`BrowserState::agent_aside`): the profile's Agent Space and the person's first space, one of
/// them current and the other `aside`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AgentAside {
    /// The profile's Agent Space.
    pub agent: SpaceId,
    /// The space that is not the current one, whose tabs are drawn besides the current strip: the
    /// Agent Space while the person is in the first space, the first space while they are in the
    /// Agent Space.
    pub aside: SpaceId,
}

impl AgentAside {
    /// Is the person in the Agent Space (so the current strip is its tabs, and the aside ones are
    /// the person's own)?
    pub fn in_agent_space(&self) -> bool {
        self.aside != self.agent
    }
}

/// The state the engine owns. Commands read it; only `apply` changes it.
#[derive(Debug, Clone)]
pub struct BrowserState {
    /// The tabs of the current space (`spaces.current()`): what every command and every view of
    /// the window means by "the tabs". The other spaces' tabs are in `parked`.
    pub strip: Strip,
    /// The current profile's spaces and which one is current. With the `spaces` flag off the
    /// state still holds them (one Personal space), and nothing shows them.
    pub spaces: Spaces,
    /// The person's profiles and which one is current (the world's file). One Personal profile
    /// until a second one is made.
    pub profiles: Profiles,
    /// The strips of the spaces that are not current, by space. Empty with one
    /// space. `strip_holding` finds a tab in them. Their tabs are asleep or records (R1): the
    /// leaving rules of a switch and the normal sleep timer see to it.
    pub parked: BTreeMap<SpaceId, Strip>,
    /// The browser's windows (#29). `strip`, `parked`, `spaces.current()` and `sidebar_folded` are
    /// the front one's; the others hold theirs here (see the module docs of `windows`).
    pub windows: Windows,
    pub settings: Settings,
    pub ids: IdGen,
    pub pressure: Pressure,
    /// The pages visited. Only a visit from a tab that may persist (R4) is recorded here.
    pub history: History,
    /// When the history was last cleared (`Event::HistoryCleared`, its `at`); `Millis(0)` before
    /// any clear. A visit stamped before it, or of a load that began before it (`Tab::load_began`),
    /// is not recorded: a clear wins over the pages that were still loading. Runtime only.
    pub cleared_at: Millis,
    /// How many times the history changed this run (a page recorded or retitled, removed or
    /// cleared). A view that shows the history asks again only when this moved. Runtime only.
    pub history_rev: u64,
    /// The person's bookmarks (F8): what the store gave back at start, as changed since.
    /// `history.clear` never touches them.
    pub bookmarks: BookmarkTree,
    /// How many times the bookmarks changed this run. A view that shows them asks again only when
    /// this moved. Runtime only.
    pub bookmarks_rev: u64,
    /// True when the run is in a test world (R9). The app sets it before the engine starts;
    /// the test-only commands read it.
    pub world_is_test: bool,
    /// True when the web engine can kill a page's process on request. The app sets it before
    /// the engine starts; `tab.crashForTest` reads it.
    pub kill_for_test: bool,
    /// True when the web engine cannot hide parts of a page with a user style sheet
    /// (`Capabilities::host_style_sheets` is false: a WebKit without the SPI). The app sets it before
    /// the engine starts; `curtain.pick` reads it, so a pick is refused up front instead of ending
    /// with "Hidden." and nothing hidden. False by default.
    pub sheets_missing: bool,
    /// True when the web engine cannot float a page's video (`Capabilities::pip` is false: a
    /// WebKit without the SPI that lets a view's pages use picture in picture). The app sets it
    /// before the engine starts; `pip.toggle` reads it, so a press is refused up front instead of
    /// ending with nothing floating, and `float_on_leave` asks nothing. False by default.
    pub pip_missing: bool,
    /// True when the web engine can open the Web Inspector (`Capabilities::inspector`, P3e: WebKit's
    /// private `_inspector`). The app sets it before the engine starts; `page.inspect` reads it.
    /// False by default: unknown is "not there", never a call into a selector nobody checked.
    pub has_inspector: bool,
    /// The web engine can run the forms script in a world of its own (`Capabilities::sign_in_forms`,
    /// P4): without it `vault.fill` is `Unavailable`. False by default; the app sets it.
    pub has_sign_in_forms: bool,
    /// True when the web engine cannot run reading mode in an isolated world
    /// (`Capabilities::isolated_world` is false: WebView2 on Windows, parity `G-13`). The app sets
    /// it before the engine starts; `reader.toggle` reads it, so a press is refused up front
    /// instead of emitting an `Effect::Eval` that fails silently. False by default.
    pub reader_missing: bool,
    /// True when the web engine cannot install Shield content-blocking rule lists
    /// (`Capabilities::content_rules` is false: WebView2 on Windows, parity `G-01`/`G-13`). The app
    /// sets it before the engine starts; the Settings page reads it to dim Shield controls. False
    /// by default.
    pub content_rules_missing: bool,
    /// True when the web engine can clear cookies, site data and the cache of a store
    /// (`Capabilities::clear_data`, #8). The app sets it before the engine starts; `data.clear` and
    /// the History page's **Clear…** read it. False by default.
    pub can_clear_site_data: bool,
    /// Test worlds only (R9): rules the app adds to the shipped Shield list, from
    /// `EMBLEM_TEST_SHIELD_EXTRA`, so `cargo xtask bench demo-local` can block a fixture ad host.
    /// The app sets it only in a test world, and the Shield commands ignore it unless
    /// `world_is_test` is set too.
    pub shield_test_extra: Vec<Rule>,
    /// The site icons known this run, by site: the store's (loaded at start) and those fetched
    /// since, a bench tab's included (memory only). Never a private tab's (R4). At most
    /// `icons::ICON_CAP` of them and `icons::ICON_BYTES_BUDGET` bytes: `Event::IconStored` drops
    /// the least recently stored or visited ones when it passes either.
    pub icons: BTreeMap<IconKey, Png>,
    /// Which of `icons` was stored or used last (its site visited by a tab that may persist), so
    /// the first to go is known. Runtime only.
    pub icon_recency: IconRecency,
    /// The sites whose icon the last `Event::IconStored` dropped to stay within the limits and
    /// that had a row in the store: `Persisted::from_event` puts them in that event's record, so
    /// the rows go from the file too. Runtime only; it is the last event's, so read it right
    /// after `apply`.
    pub icons_dropped: Vec<IconKey>,
    /// The sites whose pages the last `Event::HistoryCleared` took from the history, and those of a
    /// visit it swallowed (a page that was loading when the person cleared: a first visit is on no
    /// row the clear took): an icon that lands for one of them with no page of it back in the
    /// history is the fetch of such a page, and is not stored (`icon_is_stale`). A recorded visit
    /// takes a site off it. Replaced at each clear (the race lasts a page load); runtime only.
    pub icons_cleared: BTreeSet<IconKey>,
    /// The sites of `icons` whose icon is on disk: loaded from the store at start (the app sets
    /// it with `icons`), or stored this run for a tab that may persist. A site that is in `icons`
    /// and not here (a bench tab fetched it) is written when a normal tab visits it.
    pub icons_persisted: BTreeSet<IconKey>,
    /// The sites (registrable domains) whose certificate errors the person let through this run
    /// (**Visit anyway**, `Event::CertBypassed`), each for private tabs (`true`) or for the others:
    /// a private tab's bypass never excuses a normal tab, nor the reverse. Never written (inv §5).
    pub cert_bypass: BTreeSet<(bool, String)>,
    /// The downloads (F8): the store's rows (loaded at start, `Downloads::restored`) and those
    /// started since. A private tab's is here only while it runs or is paused (R4).
    pub downloads: Downloads,
    /// The downloads whose row the last `Event::DownloadStarted` dropped to stay within
    /// `downloads::DOWNLOAD_CAP` and that had a row in the store: `Persisted::from_event` puts them
    /// in that event's record, so the rows go from the file too. Runtime only; it is the last
    /// event's, so read it right after `apply`.
    pub downloads_dropped: Vec<emblem_primitives::DownloadId>,
    /// The sites (registrable domains) the person let download without a gesture this run
    /// (`Event::DownloadSiteAllowed`), each for private tabs (`true`) or for the others. Never
    /// written.
    pub download_allow: BTreeSet<(bool, String)>,
    /// What private tabs may capture this run, per site (`Event::CaptureSiteAllowed` from a private
    /// tab, #80): a private **Allow** never goes into the settings (R4) and never lets a normal tab
    /// in; a normal tab's is in `Settings::camera_sites` / `microphone_sites`. Never written.
    pub capture_allow: BTreeSet<(Device, String)>,
    /// The reading pages (reading mode): the HTML each reader tab shows, kept so the tab can sleep
    /// (its view is destroyed) and wake (rebuilt from this) under R1. Runtime only: never written,
    /// private tabs' included (R4); gone with the tab.
    pub readers: Readers,
    /// What the person hid on sites (the Curtain): the store's rows, as changed since. Only a normal
    /// tab's rule is here (R4).
    pub curtain: Curtain,
    /// What a private or bench tab hid, for that tab only: applied to its pages on the same host,
    /// never written, never listed, gone with the tab (R4). Runtime only.
    pub curtain_tabs: BTreeMap<TabId, Curtain>,
    /// The element picks in progress, one per tab at most (`curtain.pick`). A pick ends with its
    /// answer, Esc, its timeout, a second ⇧⌘H, its page (a navigation), its tab or its view.
    /// Runtime only.
    pub picks: BTreeMap<TabId, PendingPick>,
    /// The updater (F15): what is running, whether updates are on at all, where a check is
    /// (`update::UpdateState`) and whether one is in flight. The app sets `running` and `config`
    /// before the engine starts; only `Event::UpdateChanged` changes the rest. Runtime only: a
    /// staged update is on disk, and the next launch finds it.
    pub update: UpdateRuntime,
    /// The sidebar is folded away (⌘S, `window.toggleSidebar`). The window's, for this run only:
    /// never written, so a restored session starts unfolded, except that a launch with the
    /// `sidebar_hides` flag on starts folded (`BrowserState::with_settings`). Only
    /// `Event::SidebarFolded` changes it.
    pub sidebar_folded: bool,
    /// How big each page is shown (`page.zoom`): per tab (this run only) and per site (written, one
    /// row per site of the profile, #9).
    pub zoom: Zoom,
    /// Passwords (P4): the saved sign-ins' index, the offer list, the save prompt, the sign-in
    /// tracker and the Never sites. Only `never` is written (the world file, `Record::VaultNever`).
    pub vault: VaultState,
    /// How many loads failed this run (`Event::TabLoadFailed`): the serial of the latest one
    /// (`LoadFailed::serial`). Runtime only.
    pub load_failures: u64,
}

impl Default for BrowserState {
    fn default() -> Self {
        let mut ids = IdGen::new();
        let window = ids.next_window();
        BrowserState {
            strip: Strip::default(),
            spaces: Spaces::default(),
            profiles: Profiles::default(),
            parked: BTreeMap::new(),
            windows: Windows::new(window),
            settings: Settings::default(),
            ids,
            pressure: Pressure::Normal,
            history: History::default(),
            cleared_at: Millis(0),
            history_rev: 0,
            bookmarks: BookmarkTree::new(),
            bookmarks_rev: 0,
            world_is_test: false,
            kill_for_test: false,
            sheets_missing: false,
            pip_missing: false,
            has_inspector: false,
            has_sign_in_forms: false,
            reader_missing: false,
            content_rules_missing: false,
            can_clear_site_data: false,
            shield_test_extra: Vec::new(),
            icons: BTreeMap::new(),
            icon_recency: IconRecency::default(),
            icons_dropped: Vec::new(),
            icons_cleared: BTreeSet::new(),
            icons_persisted: BTreeSet::new(),
            cert_bypass: BTreeSet::new(),
            downloads: Downloads::default(),
            downloads_dropped: Vec::new(),
            download_allow: BTreeSet::new(),
            capture_allow: BTreeSet::new(),
            readers: Readers::default(),
            curtain: Curtain::default(),
            curtain_tabs: BTreeMap::new(),
            picks: BTreeMap::new(),
            update: UpdateRuntime::default(),
            sidebar_folded: false,
            zoom: Zoom::default(),
            vault: VaultState::default(),
            load_failures: 0,
        }
    }
}

impl BrowserState {
    /// The state of a launch whose settings are `settings`: the sidebar starts folded exactly when
    /// the `sidebar_hides` flag is on, and every other field is what `default()` gives. (The flag is
    /// read here and never again, so turning it on later does not fold a window that is open.)
    pub fn with_settings(settings: Settings) -> BrowserState {
        BrowserState {
            sidebar_folded: settings.flags.sidebar_hides,
            settings,
            ..BrowserState::default()
        }
    }

    /// Is an icon for `key`, stamped `at`, the leftover of a clear? True when no page on that site is
    /// in the history and either the icon is stamped before the last clear (`cleared_at`) or the last
    /// clear took pages of that site (`icons_cleared`): a page that was loading when the person
    /// cleared has its icon fetched after the clear (and stamped when it lands, so after
    /// `cleared_at`), and storing it would put a row in the `icons` table with no page behind it,
    /// after the clear's compaction. `Persisted::from_event` asks it too (a tab that may persist).
    pub fn icon_is_stale(&self, key: &IconKey, at: Millis) -> bool {
        if at >= self.cleared_at && !self.icons_cleared.contains(key) {
            return false;
        }
        !self
            .history
            .entries
            .values()
            .any(|entry| IconKey::of(&entry.url).as_ref() == Some(key))
    }

    /// Drops the least recently stored or visited icons until `icons` is within `ICON_CAP` and
    /// `ICON_BYTES_BUDGET` (`icons::keep_count`), and notes in `icons_dropped` those that were in
    /// the store. `written` says whether the event that stored the icon is written: only then may an
    /// icon that is in the store be dropped (its delete travels with that event's record). An event
    /// that is not written (a bench tab's) drops the rows that are not in the store, the new icon
    /// among them, so no row is left in the file that memory has forgotten.
    fn evict_icons(&mut self, written: bool) {
        let bytes: usize = self.icons.values().map(|png| png.bytes().len()).sum();
        if self.icons.len() <= icons::ICON_CAP && bytes <= icons::ICON_BYTES_BUDGET {
            return;
        }
        // The most recent first; on a tie the larger key stays (as `Store::load_icons` does).
        let mut order: Vec<(u64, &IconKey, usize)> = self
            .icons
            .iter()
            .map(|(key, png)| (self.icon_recency.of(key), key, png.bytes().len()))
            .collect();
        order.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(a.1)));
        let dropped: Vec<IconKey> = if written {
            let kept = icons::keep_count(order.iter().map(|(_, _, size)| *size));
            order
                .split_off(kept)
                .into_iter()
                .map(|(_, key, _)| key.clone())
                .collect()
        } else {
            // From the least recent: only a row that is not in the store goes, until it fits.
            let mut count = order.len();
            let mut total = bytes;
            let mut gone = Vec::new();
            for (_, key, size) in order.iter().rev() {
                if count <= icons::ICON_CAP && total <= icons::ICON_BYTES_BUDGET {
                    break;
                }
                if !self.icons_persisted.contains(*key) {
                    gone.push((*key).clone());
                    count -= 1;
                    total = total.saturating_sub(*size);
                }
            }
            gone
        };
        for key in dropped {
            self.icons.remove(&key);
            if self.icons_persisted.remove(&key) {
                self.icons_dropped.push(key);
            }
        }
        let icons = &self.icons;
        self.icon_recency.retain(|key| icons.contains_key(key));
    }

    /// The space whose tabs the window shows besides the current space's while the `spaces` flag is
    /// off (`AgentAside`), if any.
    ///
    /// With the flag off the window shows one space, the first, and no space dots. The Agent Space
    /// (MCP 3d-ii) is the one exception: an approved agent session works there by default, and every
    /// tab an agent works in must be one the person can see and Stop (ADR-010 decision 3). So:
    /// - in the first space, the Agent Space's tabs are shown after the person's, while it has any;
    /// - in the Agent Space (the person clicked one of its tabs), the first space's tabs are shown
    ///   before its own, so the person can go back. A launch with the flag off is in the first
    ///   space, and so is turning the flag off.
    ///
    /// `None` with the flag on (every space has its dot), with no Agent Space, with an Agent Space
    /// holding no tab while the person is in the first space, and in any other space.
    pub fn agent_aside(&self) -> Option<AgentAside> {
        if self.settings.flags.spaces {
            return None;
        }
        let agent = self.spaces.agent_space()?.id;
        let current = self.spaces.current();
        if current == agent {
            return Some(AgentAside {
                agent,
                aside: SpaceId::FIRST,
            });
        }
        let holds_tabs = self.parked.get(&agent).is_some_and(|s| !s.tabs.is_empty());
        (current == SpaceId::FIRST && holds_tabs).then_some(AgentAside {
            agent,
            aside: agent,
        })
    }

    /// The aside space (`agent_aside`) when it holds the open tab `tab`: a tab the window shows that
    /// is not in the current strip, which the person may select or close from there.
    pub fn aside_space_of(&self, tab: TabId) -> Option<SpaceId> {
        let aside = self.agent_aside()?.aside;
        self.parked.get(&aside)?.get(tab).map(|_| aside)
    }

    /// The strip that holds the tab `tab` (an open one: not a tab in a closed list), of any window:
    /// the current strip first, then the parked ones, then the other windows'. `None` when no strip
    /// has it. A report about a tab that is not in a space the person is looking at (a title, a load,
    /// a sound) is about the tab in the strip this finds, never about the current strip's selection.
    pub fn strip_holding(&self, tab: TabId) -> Option<&Strip> {
        self.strips().find(|strip| strip.get(tab).is_some())
    }

    /// `strip_holding`, to change the tab.
    pub fn strip_holding_mut(&mut self, tab: TabId) -> Option<&mut Strip> {
        self.strips_mut().find(|strip| strip.get(tab).is_some())
    }

    /// The tab with this id in any strip of any window, open or in a closed list (`Strip::find`): the
    /// current strip first. `Event::persistence` asks it after an event is applied, so a tab that was
    /// just closed, in whichever space, is still found.
    pub fn find_tab(&self, tab: TabId) -> Option<&Tab> {
        self.strips().find_map(|strip| strip.find(tab))
    }

    /// The open tab in which the web engine can ask the person about the held file `d`
    /// (`DownloadEntry::held`). `None`: it can't, or that tab is closed.
    pub fn asks_in(&self, d: &DownloadEntry) -> Option<TabId> {
        d.held?.tab.filter(|t| self.space_holding(*t).is_some())
    }

    /// The space whose strip holds the open tab `tab`: the current space for a tab in the current
    /// strip, a parked one's own. `None` for a tab that is no strip's (closed, or not yet opened).
    pub fn space_holding(&self, tab: TabId) -> Option<SpaceId> {
        if self.strip.get(tab).is_some() {
            return Some(self.spaces.current());
        }
        let parked = |parked: &BTreeMap<SpaceId, Strip>| {
            parked
                .iter()
                .find(|(_, strip)| strip.get(tab).is_some())
                .map(|(space, _)| *space)
        };
        parked(&self.parked).or_else(|| {
            self.windows.back().values().find_map(|w| {
                if w.strip.get(tab).is_some() {
                    w.space
                } else {
                    parked(&w.parked)
                }
            })
        })
    }

    /// Every open tab of every space of every window (`strips`).
    pub fn tabs_everywhere(&self) -> impl Iterator<Item = &Tab> {
        self.strips().flat_map(|strip| strip.tabs.iter())
    }

    /// The failed load the window says now: the selected tab's (`Tab::failed`), with the tab. A
    /// background tab's failure is said only once the person selects it.
    pub fn selected_load_failure(&self) -> Option<(TabId, &LoadFailed)> {
        let tab = self.strip.selected_tab()?;
        tab.failed.as_ref().map(|f| (tab.id, f))
    }

    /// The New Tab page's settings as the current space shows them: the shared ones
    /// (`Settings::new_tab`), with the space's own sites in place of the shared ones when Spaces is
    /// on and it has some (`Space::new_tab`; an emptied set is one). What the page draws and what a
    /// change to it starts from.
    pub fn new_tab(&self) -> Cow<'_, NewTabSettings> {
        let shared = &self.settings.new_tab;
        let own = self
            .settings
            .flags
            .spaces
            .then(|| self.spaces.current_space().new_tab.as_ref())
            .flatten();
        match own {
            Some(own) => Cow::Owned(shared.clone().with_sites(own.clone())),
            None => Cow::Borrowed(shared),
        }
    }

    /// The open tab `tab`, to change it, wherever it is (`strip_holding_mut`).
    fn tab_mut(&mut self, tab: TabId) -> Option<&mut Tab> {
        self.strip_holding_mut(tab)
            .and_then(|strip| strip.get_mut(tab))
    }

    /// The person goes to the space `space` (`Event::SpaceEntered`): the current strip is parked
    /// under the space it belonged to (its selected tab steps back to `Background`, the selection is
    /// remembered), and the strip of `space` is the current one (its remembered tab is the one on
    /// screen when it has a view). A space with no parked strip gets an empty one; an empty strip is
    /// not parked. The current space and a space that is not there change nothing.
    fn enter_space(&mut self, space: SpaceId) {
        let from = self.spaces.current();
        if space == from || self.spaces.get(space).is_none() {
            return;
        }
        let mut leaving = std::mem::take(&mut self.strip);
        leaving.leave();
        if !(leaving.tabs.is_empty() && leaving.closed.is_empty()) {
            self.parked.insert(from, leaving);
        }
        self.strip = self.parked.remove(&space).unwrap_or_default();
        self.strip.arrive();
        self.spaces.set_current(space);
    }

    /// The space `space` is deleted (`Event::SpaceRemoved`) with its tabs. The first space cannot be
    /// (nothing happens), and a space that is not there is nothing. Should it be the current one the
    /// first space is entered first, so there is always a current space that is there. What the state
    /// kept for the tabs it held (readers, hidden elements, picks, zoom) goes with them. Its closed
    /// tabs are not offered to `reopen`: they went with it.
    fn remove_space(&mut self, space: SpaceId) {
        if space == SpaceId::FIRST || self.spaces.get(space).is_none() {
            return;
        }
        if space == self.spaces.current() {
            self.enter_space(SpaceId::FIRST);
        }
        if let Some(strip) = self.parked.remove(&space) {
            self.forget_tabs_of(&strip);
        }
        // Another window's tabs of it go the same way. (One that shows it: `space.delete` refuses,
        // so none does; should one, it goes to the first space.)
        let mut gone = Vec::new();
        for window in self.windows.back_mut().values_mut() {
            if window.space == Some(space) {
                window.strip.leave();
                gone.push(std::mem::take(&mut window.strip));
                window.space = Some(SpaceId::FIRST);
                window.strip = window.parked.remove(&SpaceId::FIRST).unwrap_or_default();
                window.strip.arrive();
            }
            gone.extend(window.parked.remove(&space));
        }
        for strip in &gone {
            self.forget_tabs_of(strip);
        }
        self.spaces.remove(space);
    }

    /// What the state kept for the tabs of `strip`, open or closed (readers, hidden elements, picks,
    /// zoom), goes with them.
    pub(crate) fn forget_tabs_of(&mut self, strip: &Strip) {
        for tab in strip.tabs.iter().chain(strip.closed.iter().map(|c| &c.tab)) {
            self.readers.drop_tab(tab.id);
            self.curtain_tabs.remove(&tab.id);
            self.picks.remove(&tab.id);
            self.zoom.forget_tab(tab.id);
        }
    }

    /// The tab `tab` moves to the end of the strip of `space` (`Event::TabMovedToSpace`), pins to the
    /// end of that strip's pins, without going there: from the current strip or a parked one, into a
    /// parked one or the current one. A tab that is on screen steps back to `Background` (only the
    /// strip on screen has an `Active` tab), and the strip it left selects a neighbour. A private
    /// tab never moves (R4: it belongs to no space), nor does a tab into the space it is in, or one
    /// that is not there, or into a space that is not there.
    fn move_tab_to_space(&mut self, tab: TabId, space: SpaceId) {
        let Some(from) = self.space_holding(tab) else {
            return;
        };
        if from == space || self.spaces.get(space).is_none() {
            return;
        }
        let on_screen = from == self.spaces.current();
        let source = if on_screen {
            Some(&mut self.strip)
        } else {
            self.parked.get_mut(&from)
        };
        let Some(source) = source else {
            return;
        };
        if source.get(tab).is_none_or(|t| t.private) {
            return;
        }
        let Some(mut moved) = source.take(tab) else {
            return;
        };
        // A parked strip that lost its remembered tab picked a neighbour, which stepped up to
        // `Active`: only the strip on screen has one.
        if !on_screen {
            source.leave();
        }
        if moved.life == Life::Active {
            moved.life = Life::Background;
        }
        let dest = if space == self.spaces.current() {
            &mut self.strip
        } else {
            self.parked.entry(space).or_default()
        };
        dest.push_moved(moved);
    }

    /// May `site` (`dialogs::capture_site`) capture everything `what` asks for, in a tab that is
    /// `private` (or not), without asking (#80)? A normal tab reads the settings' lists; a private
    /// tab reads what was allowed in private tabs this run, and never the settings (a private tab
    /// must not show that a site was allowed before, nor a normal tab what a private one allowed).
    pub fn capture_allowed(&self, private: bool, site: &str, what: Capture) -> bool {
        what.devices().iter().all(|device| {
            if private {
                self.capture_allow.contains(&(*device, site.to_owned()))
            } else {
                let sites = match device {
                    Device::Camera => &self.settings.camera_sites,
                    Device::Microphone => &self.settings.microphone_sites,
                };
                sites.contains(site)
            }
        })
    }

    /// The tab the window says is using the camera, the microphone or the screen (#80): the selected
    /// one if its page does, else the first one that does, in any space of the profile and any window, so none
    /// captures unseen.
    pub fn capturing_tab(&self) -> Option<&Tab> {
        self.strip
            .selected_tab()
            .into_iter()
            .chain(self.tabs_everywhere())
            .find(|t| t.hold.in_use.any())
    }

    /// The folder a new bookmark goes in: the Bar while the bookmarks bar is on, else the root.
    pub fn bookmark_folder(&self) -> BookmarkId {
        if self.settings.flags.bookmarks_bar {
            BookmarkTree::BAR
        } else {
            BookmarkTree::ROOT
        }
    }

    /// The bookmark of the selected tab's page, if that page may be kept (`page_to_keep`: never a
    /// private tab's, R4) and is. Of several, the one in `bookmark_folder` (where `bookmark.add`
    /// looks), else the one made first. Costs a pass over the bookmarks: not for every frame.
    pub fn kept_page(&self) -> Option<BookmarkId> {
        let url = page_to_keep(self.strip.selected_tab()?).ok()?;
        let folder = self.bookmark_folder();
        let mut first = None;
        for id in self.bookmarks.links_to(&url) {
            if self.bookmarks.get(id).and_then(|i| i.parent) == Some(folder) {
                return Some(id);
            }
            first = first.or(Some(id));
        }
        first
    }

    /// The dialog the window shows now: the selected tab's first one (`dialogs`). A dialog of a
    /// tab that is not selected waits until it is.
    pub fn shown_dialog(&self) -> Option<&Dialog> {
        self.strip.selected_tab()?.dialogs.first()
    }

    /// Is `id` on screen (split view, #28)? The selected tab of the strip a window shows, plus its
    /// partner in a pair while `split_view` is on: one tab or two per window (#29). With this and
    /// `Strip::on_screen`, the only place that says which tabs are `Active` (R1).
    pub fn on_screen(&self, id: TabId) -> bool {
        let split_on = self.settings.flags.split_view;
        std::iter::once(&self.strip)
            .chain(self.windows.back().values().map(|w| &w.strip))
            .any(|strip| strip.on_screen(split_on).contains(id))
    }

    /// The pair on screen (split view, #28): the selected tab's, with the `split_view` flag on.
    /// `None` shows the selected tab alone. The window draws from this.
    pub fn shown_pair(&self) -> Option<&TabPair> {
        self.strip.shown_pair(self.settings.flags.split_view)
    }

    /// Does any strip, one on screen or a parked one, hold a pair?
    fn any_pair(&self) -> bool {
        self.strips().any(|strip| !strip.splits.is_empty())
    }

    /// Drops the pairs that no longer hold, in every strip, and makes the on-screen tabs with a
    /// view `Active` and every other tab with a view `Background` (split view, #28; plan decision
    /// 4): the one rule for selection, close, move, a space change and the flag turning off.
    /// `apply` runs it only while some strip has (or just had) a pair, so with no pair it costs
    /// nothing. Every window's strips (#29) are settled the same way.
    pub fn settle_on_screen(&mut self) {
        let split_on = self.settings.flags.split_view;
        settle_window(&mut self.strip, &mut self.parked, split_on);
        for window in self.windows.back_mut().values_mut() {
            settle_window(&mut window.strip, &mut window.parked, split_on);
        }
    }

    /// Changes the state as `e` says. An event about a tab that is not there changes nothing.
    /// An event about a tab of another window is applied there (#29), and which window is in front
    /// does not change.
    pub fn apply(&mut self, e: &Event) {
        // Split view (#28): a state with a pair before or after the event is settled after it.
        let paired = self.any_pair();
        let elsewhere = if self.windows.several() {
            e.strip_tab()
                .and_then(|tab| self.window_of(tab))
                .filter(|window| *window != self.windows.current())
        } else {
            None
        };
        match elsewhere {
            Some(window) => self.in_window(window, |st| st.apply_event(e)),
            None => self.apply_event(e),
        }
        if paired || self.any_pair() {
            self.settle_on_screen();
        }
    }

    /// Runs `f` with the state's own fields the window `id`'s, and puts them back.
    fn in_window(&mut self, id: WindowId, f: impl FnOnce(&mut BrowserState)) {
        let here = self.windows.current();
        self.swap_window(id);
        f(self);
        // `f` applied an event about one tab: it opened, closed and focused no window.
        self.swap_window(here);
    }

    fn apply_event(&mut self, e: &Event) {
        let split_on = self.settings.flags.split_view;
        match e {
            Event::TabOpened(tab) => {
                // A page of a space that is not on screen opened it (#183): it goes beside that page,
                // and the person's space does not change.
                let beside = tab
                    .opener
                    .filter(|opener| self.strip.get(*opener).is_none())
                    .and_then(|opener| Some((opener, self.strip_holding_mut(opener)?)));
                match beside {
                    Some((opener, strip)) => {
                        strip.insert_after(tab.clone(), opener);
                    }
                    // After the pair on screen, never between its pages (plan decision 3).
                    None => {
                        self.strip.insert_after_on_screen(tab.clone(), split_on);
                    }
                }
            }
            Event::TabClosed(id) => {
                // In whichever space the tab is: a parked tab closes into its own strip's list.
                let current = self.strip.get(*id).is_some();
                if let Some(strip) = self.strip_holding_mut(*id) {
                    strip.close(*id);
                    // The strip picked a neighbour as it closed, and that one steps up to `Active`.
                    // Only the strip on screen has an `Active` tab (the sleeper only puts a
                    // `Background` one to sleep), so a parked strip steps it back down.
                    if !current {
                        strip.leave();
                    }
                }
                self.readers.drop_tab(*id);
                self.curtain_tabs.remove(id);
                self.picks.remove(id);
                self.zoom.forget_tab(*id);
                self.vault.forget_tab(*id);
            }
            // A tab of a space that is not on screen (an agent session's `tab.select` in a space
            // it may use, MCP 3d-ii): that space's strip remembers it as its selection, for when
            // the person goes there. Nothing on screen changes, and no tab of it is `Active`.
            Event::TabSelected { id, at } if self.strip.get(*id).is_none() => {
                if let Some(strip) = self
                    .parked
                    .values_mut()
                    .find(|strip| strip.get(*id).is_some())
                {
                    strip.select(*id);
                    strip.leave();
                    strip.touch(*id, *at);
                }
            }
            Event::TabSelected { id, at } => {
                self.vault.on_selected(*id);
                // Every tab on screen before and after is in use until now (a split's partner
                // too), so its time to sleep counts from here.
                let before = self.strip.on_screen(split_on);
                if self.strip.select(*id) {
                    let after = self.strip.on_screen(split_on);
                    for tab in before.iter().chain(after.iter()) {
                        self.strip.touch(tab, *at);
                    }
                }
            }
            // With split view on, a pair moves as one and nothing lands between its pages (plan
            // decision 3).
            Event::TabMoved { id, to } if split_on => self.strip.move_keeping_pairs(*id, *to),
            Event::TabMoved { id, to } => self.strip.move_to(*id, *to),
            // Split view (#28): the strip on screen's pairs.
            Event::SplitMade { left, right } => {
                self.strip
                    .make_pair(*left, *right, crate::tabs::split::PAIR_EVEN);
            }
            Event::SplitSeparated { tab } => {
                self.strip.separate(*tab);
            }
            Event::SplitSwapped { tab } => {
                self.strip.swap_pair(*tab);
            }
            Event::SplitRotated { tab } => {
                self.strip.rotate_pair(*tab);
            }
            Event::SplitResized { tab, permille } => {
                self.strip.resize_pair(*tab, *permille);
            }
            Event::TabPinned { id, pinned: true } => self.strip.pin(*id),
            Event::TabPinned { id, pinned: false } => self.strip.unpin(*id),
            Event::TabNavigated { id, url } => {
                if let Some(tab) = self.tab_mut(*id) {
                    tab.url = Some(url.clone());
                    tab.navs = tab.navs.wrapping_add(1);
                    // The blocked pop-ups and the dialogs were the page before's.
                    tab.blocked.clear();
                    tab.dialogs.clear();
                    // A new page, or a new address asked for: a failure before it is history.
                    tab.failed = None;
                    // `pip` stays: this is a navigation that was ASKED for, and the old page may stay
                    // (a refused address, a `#fragment` of the page itself, a load that fails) with
                    // its floating video. The page's commit ends it (`Committed`, which the engine
                    // turns into `PipChanged {false}`), and so does its view going.
                }
                // The page a pick was for is gone.
                self.picks.remove(id);
                // A reader tab that goes to another page is a tab like any other: its kept page
                // goes (the engine gives it a view of the new page).
                if !self
                    .strip_holding(*id)
                    .and_then(|strip| strip.get(*id))
                    .is_some_and(|t| t.is_reader())
                {
                    self.readers.drop_tab(*id);
                }
            }
            Event::TabTitle { id, title } => {
                if let Some(tab) = self.tab_mut(*id) {
                    tab.title.clone_from(title);
                }
            }
            Event::TabRenamed { id, name } => {
                if let Some(tab) = self.tab_mut(*id) {
                    tab.name.clone_from(name);
                }
            }
            Event::TabMuted { id, muted } => {
                if let Some(tab) = self.tab_mut(*id) {
                    tab.muted = *muted;
                }
            }
            Event::TabLife { id, life, surface } => {
                // Only the strip on screen has a selected tab that is `Active`: a parked strip
                // remembers its selection, but its tabs are all `Background` when they have a view.
                let selected = self.on_screen(*id);
                if let Some(tab) = self.tab_mut(*id) {
                    // A late event must not strand a view: with a view, the selected tab is
                    // `Active` and every other tab `Background` (the only life `tick` sleeps).
                    // A life without a view is taken as stated.
                    tab.life = match *life {
                        Life::Active | Life::Background if selected => Life::Active,
                        Life::Active | Life::Background => Life::Background,
                        other => other,
                    };
                    if !life.has_view() {
                        tab.surface = None;
                        // No view, no page that could be loading, or waiting on a dialog.
                        tab.loading = false;
                        tab.load_began = None;
                        tab.dialogs.clear();
                        // The floating window went with the view, and so did what the page held.
                        tab.pip = false;
                        tab.hold = tab.hold.without_page();
                        tab.failed = None;
                        // The picker lived in the view's page.
                        self.picks.remove(id);
                    } else if surface.is_some() {
                        // A new view (`CreateView`, `RestoreView`): a fresh page, so its one
                        // automatic crash reload (R5) is there again, and the picker of the view
                        // before it is gone.
                        tab.surface = *surface;
                        tab.reload_spent = false;
                        tab.failed = None;
                        self.picks.remove(id);
                    }
                }
            }
            Event::TabHold { id, hold } => {
                if let Some(tab) = self.tab_mut(*id) {
                    tab.hold = *hold;
                }
            }
            // A private or bench tab's visit never enters the history, not even in memory (R4):
            // `history` is what the field suggests from, and what the store writes.
            Event::Visited {
                tab,
                url,
                title,
                at,
            } => {
                // The load that made this commit is over, whatever becomes of its visit.
                let began = self.tab_mut(*tab).and_then(|t| t.load_began.take());
                // A clear wins over what was in flight: a stamp before it, or a load that
                // began before it, is not a visit (a newer commit, one that began or happened
                // since, is).
                let before_clear =
                    *at < self.cleared_at || began.is_some_and(|b| b < self.cleared_at);
                if !before_clear && e.persistence(self) == Persistence::Always {
                    self.history.record(url, title, *at);
                    self.history_rev = self.history_rev.wrapping_add(1);
                    // The site's icon is in use: it is the last to be dropped for room.
                    if let Some(site) = IconKey::of(url) {
                        self.icons_cleared.remove(&site);
                        if self.icons.contains_key(&site) {
                            self.icon_recency.touch(&site);
                        }
                    }
                } else if before_clear
                    && e.persistence(self) == Persistence::Always
                    && let Some(site) = IconKey::of(url)
                {
                    // A page that was loading when the history was cleared: its visit is swallowed, and
                    // so is the icon it fetches after the clear (a first visit is on no row the clear
                    // took, so it is added here: `icon_is_stale`).
                    self.icons_cleared.insert(site);
                }
            }
            // The title of a page whose visit was recorded when it was committed. Kept out of the
            // history the same way as the visit (R4).
            Event::VisitTitled { url, title, .. } => {
                if e.persistence(self) == Persistence::Always {
                    self.history.retitle(url, title);
                    self.history_rev = self.history_rev.wrapping_add(1);
                }
            }
            Event::TabLoading { id, loading } => {
                if let Some(tab) = self.tab_mut(*id) {
                    tab.loading = *loading && tab.life.has_view();
                    if !tab.loading {
                        tab.load_began = None;
                    }
                }
            }
            Event::TabLoadBegan { id, at } => {
                if let Some(tab) = self.tab_mut(*id) {
                    tab.load_began = Some(*at);
                    // Asked for now, so in use now: a tab woken off screen for a script (#168) does
                    // not go back to sleep at the next tick for the time it slept.
                    tab.last_used = *at;
                    // Another load (a reload, a history move): what failed before is not this one.
                    tab.failed = None;
                }
            }
            // Only a tab with a view loads, so only one can fail (a late report changes nothing).
            Event::TabLoadFailed { id, url, why } => {
                let serial = self.load_failures.wrapping_add(1);
                if let Some(tab) = self.tab_mut(*id)
                    && tab.life.has_view()
                {
                    tab.failed = Some(LoadFailed {
                        url: url.clone(),
                        why: *why,
                        serial,
                    });
                    self.load_failures = serial;
                }
            }
            Event::HistoryRemoved { key } => {
                self.history.remove(key);
                self.history_rev = self.history_rev.wrapping_add(1);
            }
            Event::HistoryCleared { since, at } => {
                // The sites whose pages this clear takes (a page of them may still be loading).
                self.icons_cleared = self
                    .history
                    .entries
                    .values()
                    .filter(|entry| entry.last >= *since)
                    .filter_map(|entry| IconKey::of(&entry.url))
                    .collect();
                self.history.clear_since(*since);
                // The tabs that were closed (⇧⌘T) hold addresses of pages visited: gone with any
                // clear, whatever the range (they carry no date to cut by).
                // The closed windows too.
                for strip in self.strips_mut() {
                    strip.closed.clear();
                }
                self.windows.forget_closed();
                self.history_rev = self.history_rev.wrapping_add(1);
                self.cleared_at = self.cleared_at.max(*at);
                // What the person did not want kept goes with it: an icon stays only for a site a
                // page of the history that is left is still on (none, for everything), and a
                // download that started in the range no longer says where it came from.
                let sites: BTreeSet<IconKey> = self
                    .history
                    .entries
                    .values()
                    .filter_map(|e| IconKey::of(&e.url))
                    .collect();
                self.icons.retain(|key, _| sites.contains(key));
                self.icons_persisted.retain(|key| sites.contains(key));
                self.icon_recency.retain(|key| sites.contains(key));
                self.downloads.forget_origins_since(*since);
            }
            Event::BookmarksChanged(tree) => {
                self.bookmarks = (**tree).clone();
                self.bookmarks_rev = self.bookmarks_rev.wrapping_add(1);
            }
            Event::ShieldPaused { host, paused: true } => {
                self.settings.shield_paused_hosts.insert(host.clone());
            }
            Event::ShieldPaused {
                host,
                paused: false,
            } => {
                self.settings.shield_paused_hosts.remove(host);
            }
            Event::SettingsChanged(settings) => self.settings = settings.clone(),
            Event::PopupBlocked { tab, popup } => {
                if let Some(tab) = self.tab_mut(*tab) {
                    popups::push_blocked(&mut tab.blocked, popup.clone());
                }
            }
            Event::PopupTaken { tab, id } => {
                if let Some(tab) = self.tab_mut(*tab) {
                    tab.blocked.retain(|p| p.id != *id);
                }
            }
            Event::PopupSiteAllowed { site } => {
                self.settings.popup_sites.insert(site.clone());
            }
            Event::DialogQueued { tab, dialog } => {
                if let Some(tab) = self.tab_mut(*tab) {
                    dialogs::push_dialog(&mut tab.dialogs, dialog.clone());
                }
            }
            Event::DialogClosed { tab, id } => {
                if let Some(tab) = self.tab_mut(*tab) {
                    tab.dialogs.retain(|d| d.id != *id);
                }
            }
            Event::CertBypassed { private, site } => {
                self.cert_bypass.insert((*private, site.clone()));
            }
            Event::DownloadStarted { id, entry, .. } => {
                self.downloads_dropped.clear();
                if !self.downloads.entries.contains_key(id) {
                    self.downloads.entries.insert(*id, entry.clone());
                    if e.persistence(self) == Persistence::Always {
                        self.downloads.written.insert(*id);
                    }
                    // The list holds at most `DOWNLOAD_CAP` rows, whatever a page started.
                    self.downloads_dropped = self
                        .downloads
                        .evict(e.persistence(self) == Persistence::Always);
                }
            }
            Event::DownloadProgress { id, done, total } => {
                if let Some(d) = self.downloads.entries.get_mut(id)
                    && d.state == DownloadState::Running
                {
                    d.done = *done;
                    d.total = *total;
                }
            }
            Event::DownloadHeld { id, held } => {
                if let Some(d) = self.downloads.entries.get_mut(id)
                    && d.state == DownloadState::Running
                {
                    d.held = Some(*held);
                    if let Some(total) = d.total {
                        d.done = total;
                    }
                }
            }
            Event::DownloadChanged { id, state } => {
                let gone = match self.downloads.entries.get_mut(id) {
                    Some(d) => {
                        d.state = *state;
                        d.held = None;
                        if *state == DownloadState::Finished
                            && let Some(total) = d.total
                        {
                            d.done = total;
                        }
                        // R4: a private download is listed only while it is not over.
                        d.private && !state.is_live()
                    }
                    None => false,
                };
                if gone {
                    self.downloads.entries.remove(id);
                }
            }
            Event::DownloadRemoved { id } => {
                self.downloads.entries.remove(id);
            }
            Event::DownloadSiteAllowed { private, site } => {
                self.download_allow.insert((*private, site.clone()));
            }
            Event::CaptureSiteAllowed {
                private,
                what,
                site,
            } => {
                for device in what.devices() {
                    if *private {
                        self.capture_allow.insert((*device, site.clone()));
                    } else {
                        let sites = match device {
                            Device::Camera => &mut self.settings.camera_sites,
                            Device::Microphone => &mut self.settings.microphone_sites,
                        };
                        sites.insert(site.clone());
                    }
                }
            }
            Event::ReaderOpened {
                source,
                tab,
                url,
                html,
            } => {
                if self.strip_holding(*tab).is_some() {
                    self.readers.keep(*source, *tab, url, html);
                }
            }
            Event::HiddenAdded { tab, host, rule } => {
                // A normal tab's rule is the person's; any other tab's stays with that tab (R4).
                // The commands checked the caps and the grammar, so a refusal here is a rule that
                // is already there.
                if e.persistence(self) == Persistence::Always {
                    let _kept = self.curtain.add(host, rule.clone());
                } else if self.find_tab(*tab).is_some() {
                    let _kept = self
                        .curtain_tabs
                        .entry(*tab)
                        .or_default()
                        .add(host, rule.clone());
                }
            }
            Event::HiddenRemoved { host, selector } => {
                let at = self
                    .curtain
                    .rules(host)
                    .iter()
                    .position(|r| r.selector == *selector);
                if let Some(index) = at {
                    let _gone = self.curtain.remove(host, index, selector);
                }
            }
            Event::PickBegan { tab, pick } => {
                if self.strip_holding(*tab).is_some() {
                    self.picks.insert(*tab, pick.clone());
                }
            }
            Event::PickEnded { tab } => {
                self.picks.remove(tab);
            }
            Event::UpdateChanged {
                state,
                busy,
                scheduled,
            } => {
                self.update.state = state.clone();
                self.update.busy = *busy;
                self.update.scheduled = *scheduled;
            }
            Event::PipChanged { tab, active } => {
                // Only a tab with a view floats: a report that comes after the view went is late.
                if let Some(tab) = self.tab_mut(*tab) {
                    tab.pip = *active && tab.life.has_view();
                }
            }
            Event::PressureChanged(pressure) => self.pressure = *pressure,
            Event::SidebarFolded(folded) => self.sidebar_folded = *folded,
            // A zoom for a tab that is not there (it closed first) changes nothing.
            Event::TabZoomed { id, permille } => {
                if self.strip_holding(*id).is_some() {
                    self.zoom.set_tab(*id, *permille);
                }
            }
            // Only a normal tab's: a private or bench tab leaves no site behind, whoever sent the
            // event (R4), so a normal tab never reads a level from one.
            Event::SiteZoomed {
                host, permille, at, ..
            } => {
                if e.persistence(self) == Persistence::Always {
                    self.zoom.set_site(host, *permille, *at);
                }
            }
            Event::SiteZoomForgotten { host } => self.zoom.forget_site(host),
            Event::SiteZoomsCleared => self.zoom.forget_sites(),
            Event::TabCrashReloaded(id) => {
                if let Some(tab) = self.tab_mut(*id) {
                    tab.reload_spent = true;
                }
            }
            // The spaces: a list of them, and a strip for each (the current one's is `strip`).
            Event::SpaceAdded { space } => {
                self.spaces.add(space.clone());
            }
            Event::SpaceRenamed { space, name } => {
                self.spaces.rename(*space, name);
            }
            Event::SpaceIconSet { space, icon } => {
                self.spaces.set_icon(*space, icon);
            }
            Event::SpaceAccentSet { space, accent } => {
                self.spaces.set_accent(*space, *accent);
            }
            Event::SpaceNewTabSet { space, sites } => {
                self.spaces.set_new_tab(*space, sites.clone());
            }
            Event::SpaceMoved { space, to } => {
                self.spaces.move_to(*space, *to);
            }
            Event::SpaceRemoved { space } => self.remove_space(*space),
            Event::SpaceEntered { space } => self.enter_space(*space),
            Event::TabMovedToSpace { tab, space } => self.move_tab_to_space(*tab, *space),
            // The windows (#29).
            Event::WindowOpened { id, space, frame } => self.open_window(*id, *space, *frame),
            Event::WindowFocused { id } => self.focus_window(*id),
            Event::WindowClosed { id, kept } => self.close_window(*id, kept.as_deref().cloned()),
            Event::WindowFramed { id, frame } => self.frame_window(*id, *frame),
            Event::TabMovedToWindow { tab, window } => self.move_tab_to_window(*tab, *window),
            Event::ClosedWindowTaken => self.windows.take_closed(),
            Event::WindowsKept { dormant } => self.windows.set_dormant(dormant.clone()),
            // The profiles are the world's list; the data of a profile is not in this state's
            // tabs, so none of these touches a tab (the app swaps the rest, `enter_profile`).
            Event::ProfileAdded { profile } => self.profiles.add(profile.clone()),
            Event::ProfileRenamed { profile, name } => self.profiles.rename(profile, name),
            Event::ProfileRemoved { profile } => self.profiles.remove(profile),
            Event::ProfileSwitched { profile } => self.profiles.switch(profile),
            // Passwords (P4): each sets or clears its field (Stream B owns these arms).
            Event::VaultIndexLoaded { entries } => self.vault.index = Some(entries.clone()),
            Event::VaultOfferShown { offer } => self.vault.offer = Some(offer.clone()),
            Event::VaultOfferClosed { tab } => {
                if self.vault.offer.as_ref().is_some_and(|o| o.tab == *tab) {
                    self.vault.offer = None;
                }
            }
            Event::VaultSignIn { tracker } => self.vault.take_tracker(tracker),
            Event::VaultPromptShown { prompt } => self.vault.prompt = Some(prompt.clone()),
            Event::VaultPromptClosed { tab } => {
                if self.vault.prompt.as_ref().is_some_and(|p| p.tab == *tab) {
                    self.vault.prompt = None;
                }
            }
            Event::VaultNeverAdded { site } => {
                self.vault.never.insert(site.clone());
            }
            Event::VaultNeverRemoved { site } => {
                self.vault.never.remove(site);
            }
            Event::VaultOff => {
                self.vault.index = None;
                self.vault.offer = None;
                self.vault.prompt = None;
                self.vault.signin = vault::signin::Tracker::default();
                self.vault.pending_field = None;
            }
            // A private tab's icon is never kept, not even in memory (R4); a bench tab's is, for
            // this run. An icon for a tab that is not there changes nothing.
            Event::IconStored { tab, key, png, at } => {
                self.icons_dropped.clear();
                // The fetch of a page that was loading when the history was cleared: not stored.
                if e.persistence(self) == Persistence::Always && self.icon_is_stale(key, *at) {
                    return;
                }
                if self.find_tab(*tab).is_some_and(|t| !t.private) {
                    self.icons.insert(key.clone(), png.clone());
                    self.icon_recency.touch(key);
                    if e.persistence(self) == Persistence::Always {
                        self.icons_persisted.insert(key.clone());
                    }
                    self.evict_icons(e.persistence(self) == Persistence::Always);
                }
            }
        }
    }
}

/// `settle_on_screen` for one window: the strip it shows, and its parked ones, whose tabs are not on
/// screen.
fn settle_window(strip: &mut Strip, parked: &mut BTreeMap<SpaceId, Strip>, split_on: bool) {
    for parked in parked.values_mut() {
        parked.pairs_hold();
        settle_strip(parked, OnScreen::default());
    }
    strip.pairs_hold();
    let on = strip.on_screen(split_on);
    settle_strip(strip, on);
}

/// `settle_on_screen` for one strip: the tabs `on` names that have a view are `Active`, every other
/// tab with a view is `Background`.
fn settle_strip(strip: &mut Strip, on: OnScreen) {
    for tab in &mut strip.tabs {
        if tab.life.has_view() {
            tab.life = if on.contains(tab.id) {
                Life::Active
            } else {
                Life::Background
            };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tabs::fixtures::*;
    use crate::tabs::{Hold, Life, Transition, tick};
    use emblem_primitives::{Millis, SiteUrl, SurfaceId, TabId};

    fn open(st: &mut BrowserState, n: u64, life: Life) {
        st.apply(&Event::TabOpened(tab(n, life, 0)));
    }

    fn life(st: &BrowserState, n: u64) -> Life {
        st.strip.get(TabId(n)).unwrap().life
    }

    /// Split view (#28, plan decision 4): the two pages of the pair on screen are `Active` with the
    /// flag on, whatever moved the selection; off screen (another tab, another space, the flag off,
    /// the pair separated) they are `Background`, and the pair goes when it stops holding.
    #[test]
    fn the_pair_on_screen_is_two_active_tabs_and_nothing_else_is() {
        let mut st = BrowserState::default();
        st.settings.flags.split_view = true;
        for n in 1..=3 {
            open(&mut st, n, Life::Background);
        }
        let select = |st: &mut BrowserState, n| {
            st.apply(&Event::TabSelected {
                id: TabId(n),
                at: Millis(n * 10),
            })
        };
        select(&mut st, 1);
        st.apply(&Event::SplitMade {
            left: TabId(1),
            right: TabId(2),
        });
        assert_eq!((life(&st, 1), life(&st, 2)), (Life::Active, Life::Active));
        assert!(st.on_screen(TabId(2)) && !st.on_screen(TabId(3)));
        assert_eq!(st.shown_pair().map(|p| p.permille), Some(500));
        // Focus moves inside the pair: both stay.
        select(&mut st, 2);
        assert_eq!((life(&st, 1), life(&st, 2)), (Life::Active, Life::Active));
        // A late `TabLife` for the partner keeps it `Active`.
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Background,
            surface: Some(emblem_primitives::SurfaceId(1)),
        });
        assert_eq!(life(&st, 1), Life::Active);
        // Off the pair: both `Background`, both used until now.
        select(&mut st, 3);
        assert_eq!(
            (life(&st, 1), life(&st, 2), life(&st, 3)),
            (Life::Background, Life::Background, Life::Active)
        );
        assert_eq!(st.strip.get(TabId(1)).unwrap().last_used, Millis(30));
        select(&mut st, 1);
        // The flag off: the partner steps back; on again: it is on screen again.
        let mut off = st.settings.clone();
        off.flags.split_view = false;
        st.apply(&Event::SettingsChanged(off.clone()));
        assert_eq!(
            (life(&st, 1), life(&st, 2)),
            (Life::Active, Life::Background)
        );
        assert_eq!(
            st.strip.splits.len(),
            1,
            "the pair is kept with the flag off"
        );
        off.flags.split_view = true;
        st.apply(&Event::SettingsChanged(off));
        assert_eq!((life(&st, 1), life(&st, 2)), (Life::Active, Life::Active));
        // A ⌘T from the pair lands after it.
        open(&mut st, 4, Life::Record);
        assert_eq!(crate::tabs::fixtures::ids(&st.strip), [1, 2, 4, 3]);
        // Separated: the partner steps back.
        st.apply(&Event::SplitSeparated { tab: TabId(2) });
        assert!(st.strip.splits.is_empty());
        assert_eq!(
            (life(&st, 1), life(&st, 2)),
            (Life::Active, Life::Background)
        );
        // Made again, then a page closed: the pair is gone.
        st.apply(&Event::SplitMade {
            left: TabId(1),
            right: TabId(2),
        });
        assert_eq!(life(&st, 2), Life::Active);
        st.apply(&Event::TabClosed(TabId(1)));
        assert!(st.strip.splits.is_empty());
        assert_eq!(st.strip.selected, Some(TabId(2)));
        assert_eq!(life(&st, 2), Life::Active);
    }

    /// MCP 3d-ii: selecting a tab of a space that is not on screen makes it that space's
    /// remembered tab and changes nothing on screen: the current space, its selection and lives
    /// stay, no parked tab is `Active`, and the person finds it selected when they go there.
    #[test]
    fn selecting_a_parked_tab_is_remembered_in_its_space_only() {
        let spaces = crate::Spaces::from_parts(
            vec![
                crate::Space {
                    id: SpaceId::FIRST,
                    name: "A".to_owned(),
                    icon: "💼".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
                crate::Space {
                    id: SpaceId::from_raw(2),
                    name: "B".to_owned(),
                    icon: "🎮".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
            ],
            SpaceId::FIRST,
        );
        let mut st = BrowserState {
            spaces,
            ..BrowserState::default()
        };
        open(&mut st, 1, Life::Background);
        open(&mut st, 2, Life::Background);
        open(&mut st, 3, Life::Background);
        for (id, space) in [(2, 2), (3, 2)] {
            st.apply(&Event::TabMovedToSpace {
                tab: TabId(id),
                space: SpaceId::from_raw(space),
            });
        }
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(0),
        });
        st.apply(&Event::TabSelected {
            id: TabId(3),
            at: Millis(7),
        });
        assert_eq!(st.spaces.current(), SpaceId::FIRST);
        assert_eq!(st.strip.selected, Some(TabId(1)));
        assert_eq!(life(&st, 1), Life::Active);
        let parked = &st.parked[&SpaceId::from_raw(2)];
        assert_eq!(parked.selected, Some(TabId(3)));
        assert!(parked.tabs.iter().all(|t| t.life == Life::Background));
        assert_eq!(parked.get(TabId(3)).map(|t| t.last_used), Some(Millis(7)));
        st.apply(&Event::SpaceEntered {
            space: SpaceId::from_raw(2),
        });
        assert_eq!(st.strip.selected, Some(TabId(3)));
        assert_eq!(life(&st, 3), Life::Active);
    }

    /// MCP 3e follow-up: with the `spaces` flag off the window shows the Agent Space's tabs too,
    /// after the person's; while the person is in the Agent Space, the first space's before its
    /// own. Never another space, and nothing aside with the flag on.
    #[test]
    fn with_spaces_off_only_the_agent_space_is_shown_aside() {
        let space = |id: u64, agent: bool| crate::Space {
            id: SpaceId::from_raw(id),
            name: format!("S{id}"),
            icon: "💼".to_owned(),
            shares_sign_ins: !agent,
            agent,
            accent: 0,
            new_tab: None,
        };
        let mut st = BrowserState {
            spaces: crate::Spaces::from_parts(
                vec![space(1, false), space(2, false), space(3, true)],
                SpaceId::FIRST,
            ),
            ..BrowserState::default()
        };
        assert!(!st.settings.flags.spaces, "off by default (R6)");
        let (work, agent) = (SpaceId::from_raw(2), SpaceId::from_raw(3));
        for id in 1..=4 {
            open(&mut st, id, Life::Background);
        }
        // An Agent Space with no tab: nothing aside.
        assert_eq!(st.agent_aside(), None);
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(2),
            space: work,
        });
        assert_eq!(st.agent_aside(), None, "another space never shows");
        assert_eq!(st.aside_space_of(TabId(2)), None);
        for id in [3, 4] {
            st.apply(&Event::TabMovedToSpace {
                tab: TabId(id),
                space: agent,
            });
        }
        let in_first = AgentAside {
            agent,
            aside: agent,
        };
        assert_eq!(st.agent_aside(), Some(in_first));
        assert!(!in_first.in_agent_space());
        assert_eq!(st.aside_space_of(TabId(3)), Some(agent));
        assert_eq!(st.aside_space_of(TabId(1)), None, "the current strip's own");
        assert_eq!(st.aside_space_of(TabId(2)), None);
        // With the flag on, every space has its dot: nothing aside.
        st.settings.flags.spaces = true;
        assert_eq!(st.agent_aside(), None);
        assert_eq!(st.aside_space_of(TabId(3)), None);
        st.settings.flags.spaces = false;
        // In the Agent Space: the first space's tabs are aside.
        st.apply(&Event::SpaceEntered { space: agent });
        let in_agent = AgentAside {
            agent,
            aside: SpaceId::FIRST,
        };
        assert_eq!(st.agent_aside(), Some(in_agent));
        assert!(in_agent.in_agent_space());
        assert_eq!(st.aside_space_of(TabId(1)), Some(SpaceId::FIRST));
        assert_eq!(st.aside_space_of(TabId(3)), None);
        assert_eq!(st.aside_space_of(TabId(2)), None);
        // Its tabs closed while the person is in the first space: nothing aside.
        st.apply(&Event::SpaceEntered {
            space: SpaceId::FIRST,
        });
        st.apply(&Event::TabClosed(TabId(3)));
        st.apply(&Event::TabClosed(TabId(4)));
        assert_eq!(st.agent_aside(), None);
        // In another space (only with the flag on, or a stored state): nothing aside.
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(1),
            space: agent,
        });
        st.apply(&Event::SpaceEntered { space: work });
        assert_eq!(st.agent_aside(), None);
    }

    #[test]
    fn a_parked_pair_has_no_active_page() {
        let mut st = BrowserState::default();
        st.settings.flags.split_view = true;
        st.spaces = crate::Spaces::from_parts(
            vec![
                crate::Space {
                    id: SpaceId::FIRST,
                    name: "A".to_owned(),
                    icon: "💼".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
                crate::Space {
                    id: SpaceId::from_raw(2),
                    name: "B".to_owned(),
                    icon: "💼".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
            ],
            SpaceId::FIRST,
        );
        open(&mut st, 1, Life::Background);
        open(&mut st, 2, Life::Background);
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(0),
        });
        st.apply(&Event::SplitMade {
            left: TabId(1),
            right: TabId(2),
        });
        st.apply(&Event::SpaceEntered {
            space: SpaceId::from_raw(2),
        });
        let parked = &st.parked[&SpaceId::FIRST];
        assert!(parked.tabs.iter().all(|t| t.life == Life::Background));
        assert_eq!(parked.splits.len(), 1);
        st.apply(&Event::SpaceEntered {
            space: SpaceId::FIRST,
        });
        assert_eq!((life(&st, 1), life(&st, 2)), (Life::Active, Life::Active));
    }

    fn hidden(tab: u64, host: &str, selector: &str) -> Event {
        Event::HiddenAdded {
            tab: TabId(tab),
            host: host.to_owned(),
            rule: crate::curtain::HiddenRule {
                selector: selector.to_owned(),
                label: String::new(),
                at: Millis(1),
            },
        }
    }

    fn pip(st: &BrowserState, n: u64) -> bool {
        st.strip.get(TabId(n)).unwrap().pip
    }

    fn floating(st: &mut BrowserState, n: u64, active: bool) {
        st.apply(&Event::PipChanged {
            tab: TabId(n),
            active,
        });
    }

    #[test]
    fn a_tab_floats_until_it_is_told_it_does_not_and_a_new_tab_never_does() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        open(&mut st, 2, Life::Background);
        assert!(!pip(&st, 1) && !pip(&st, 2), "nothing floats by itself");
        floating(&mut st, 2, true);
        assert!(pip(&st, 2) && !pip(&st, 1));
        // Told twice, or told it stopped, or about a tab that is not there: no harm.
        floating(&mut st, 2, true);
        assert!(pip(&st, 2));
        floating(&mut st, 99, true);
        floating(&mut st, 2, false);
        assert!(!pip(&st, 2));
        floating(&mut st, 2, false);
        assert!(!pip(&st, 2));
    }

    #[test]
    fn only_a_tab_with_a_view_floats() {
        // `PipChanged {active: true}` that arrives for a tab with no view (it was put to sleep,
        // crashed or is only a record) is a late report: nothing floats there.
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        for dormant in [
            Life::Record,
            Life::Sleeping,
            Life::Crashed {
                auto_reloaded: false,
            },
        ] {
            open(&mut st, 2, dormant);
            floating(&mut st, 2, true);
            assert!(!pip(&st, 2), "{dormant:?}");
            st.apply(&Event::TabClosed(TabId(2)));
        }
    }

    #[test]
    fn a_navigation_that_is_only_asked_for_does_not_end_the_floating() {
        // `TabNavigated` is what a command emits when a navigation is REQUESTED (`tab.navigate`, a typed
        // address, a reload's twin): the old page may stay (a refused address, a `#fragment` of the
        // page itself, a load that fails) and its video with it. Only the page's commit ends it
        // (`Committed`, which the engine turns into `PipChanged {false}`).
        let url = |s: &str| SiteUrl::parse(s).unwrap();
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        open(&mut st, 2, Life::Background);
        floating(&mut st, 2, true);
        for to in ["https://b.example/", "https://a.example/#frag"] {
            st.apply(&Event::TabNavigated {
                id: TabId(2),
                url: url(to),
            });
            assert!(pip(&st, 2), "{to}");
        }
        floating(&mut st, 2, false);
        assert!(!pip(&st, 2));
    }

    fn fail(st: &mut BrowserState, n: u64, why: crate::LoadFailure) {
        st.apply(&Event::TabLoadFailed {
            id: TabId(n),
            url: Some(url("https://nowhere.invalid/")),
            why,
        });
    }

    fn failed(st: &BrowserState, n: u64) -> Option<(crate::LoadFailure, u64)> {
        let tab = st.strip.get(TabId(n)).unwrap();
        tab.failed.as_ref().map(|f| (f.why, f.serial))
    }

    #[test]
    fn a_failed_load_stays_with_its_tab_until_the_tab_moves_on() {
        use crate::LoadFailure::{Offline, Refused, TimedOut};
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        open(&mut st, 2, Life::Background);
        open(&mut st, 3, Life::Record);
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(1),
        });
        // Each failure has its own serial; a tab with no view cannot be loading, so a report for
        // it, or for a tab that is not there, is late and changes nothing (not even the count).
        fail(&mut st, 1, Refused);
        fail(&mut st, 3, Refused);
        fail(&mut st, 99, Refused);
        fail(&mut st, 2, TimedOut);
        assert_eq!(failed(&st, 1), Some((Refused, 1)));
        assert_eq!(failed(&st, 2), Some((TimedOut, 2)));
        assert_eq!(failed(&st, 3), None);
        assert_eq!(st.load_failures, 2);
        // The window says the selected tab's only.
        let said = st.selected_load_failure().map(|(t, f)| (t, f.serial));
        assert_eq!(said, Some((TabId(1), 1)));
        st.apply(&Event::TabSelected {
            id: TabId(2),
            at: Millis(2),
        });
        let said = st.selected_load_failure().map(|(t, f)| (t, f.serial));
        assert_eq!(said, Some((TabId(2), 2)));
        // The same failure again is another one.
        fail(&mut st, 2, TimedOut);
        assert_eq!(failed(&st, 2), Some((TimedOut, 3)));
        // A page committed, or a new address asked for: the failure is over.
        st.apply(&Event::TabNavigated {
            id: TabId(2),
            url: url("https://example.com/"),
        });
        assert_eq!(failed(&st, 2), None);
        assert_eq!(st.selected_load_failure(), None);
        // Another load (a reload, a history move): over too.
        fail(&mut st, 1, Offline);
        st.apply(&Event::TabLoadBegan {
            id: TabId(1),
            at: Millis(3),
        });
        assert_eq!(failed(&st, 1), None);
        // The view goes (sleep, crash): over.
        fail(&mut st, 1, Offline);
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Sleeping,
            surface: None,
        });
        assert_eq!(failed(&st, 1), None);
        // The page's own `TabLoading` changes nothing: the load that failed ends with it.
        fail(&mut st, 2, Offline);
        st.apply(&Event::TabLoading {
            id: TabId(2),
            loading: false,
        });
        assert_eq!(failed(&st, 2), Some((Offline, 6)));
    }

    #[test]
    fn a_view_that_goes_ends_the_floating() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        open(&mut st, 2, Life::Background);
        open(&mut st, 3, Life::Background);
        for n in [2, 3] {
            floating(&mut st, n, true);
        }
        // The view goes (sleep, crash): the floating window goes with it.
        for n in [2, 3] {
            st.apply(&Event::TabLife {
                id: TabId(n),
                life: if n == 2 {
                    Life::Sleeping
                } else {
                    Life::Crashed {
                        auto_reloaded: false,
                    }
                },
                surface: None,
            });
            assert!(!pip(&st, n), "{n}");
        }
        // A life with a view (a new view) does not start one either.
        st.apply(&Event::TabLife {
            id: TabId(2),
            life: Life::Background,
            surface: Some(SurfaceId(30)),
        });
        assert!(!pip(&st, 2));
    }

    #[test]
    fn a_closed_tab_comes_back_not_floating() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        open(&mut st, 2, Life::Background);
        st.strip.get_mut(TabId(2)).unwrap().url =
            Some(SiteUrl::parse("https://a.example/").unwrap());
        floating(&mut st, 2, true);
        st.apply(&Event::TabClosed(TabId(2)));
        // ⇧⌘T: the tab is back, with no view, and so with no floating video.
        let kept = st.strip.closed.last().unwrap();
        assert!(!kept.tab.pip);
    }

    #[test]
    fn a_floating_tab_that_is_not_selected_keeps_floating_when_selected_or_left() {
        // Selecting changes which tab is on screen, not what floats: the flag follows the video.
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        open(&mut st, 2, Life::Background);
        floating(&mut st, 2, true);
        st.apply(&Event::TabSelected {
            id: TabId(2),
            at: Millis(5),
        });
        assert!(pip(&st, 2));
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(6),
        });
        assert!(pip(&st, 2));
    }

    #[test]
    fn a_normal_tab_hides_for_good_and_a_private_one_for_itself() {
        let mut st = BrowserState::default();
        let mut private = tab(2, Life::Background, 0);
        private.private = true;
        st.apply(&Event::TabOpened(tab(1, Life::Active, 0)));
        st.apply(&Event::TabOpened(private));
        st.apply(&hidden(1, "a.test", "#one"));
        st.apply(&hidden(2, "a.test", "#two"));
        // The person's list holds the normal tab's rule only.
        assert_eq!(st.curtain.rules("a.test").len(), 1);
        assert_eq!(st.curtain.rules("a.test")[0].selector, "#one");
        // The private tab has its own, which no other tab sees.
        assert_eq!(
            st.curtain_tabs[&TabId(2)].rules("a.test")[0].selector,
            "#two"
        );
        assert!(!st.curtain_tabs.contains_key(&TabId(1)));
        // They are gone with the tab.
        st.apply(&Event::TabClosed(TabId(2)));
        assert!(st.curtain_tabs.is_empty());
        // Removing by selector takes that rule, and the host with its last.
        st.apply(&Event::HiddenRemoved {
            host: "a.test".to_owned(),
            selector: "#nope".to_owned(),
        });
        assert_eq!(st.curtain.rules("a.test").len(), 1);
        st.apply(&Event::HiddenRemoved {
            host: "a.test".to_owned(),
            selector: "#one".to_owned(),
        });
        assert!(st.curtain.is_empty());
    }

    #[test]
    fn a_pick_ends_with_its_page_its_tab_or_its_view() {
        use crate::curtain::PendingPick;
        let begin = |st: &mut BrowserState, tab: u64| {
            st.apply(&Event::PickBegan {
                tab: TabId(tab),
                pick: PendingPick {
                    token: emblem_primitives::ReplyId(tab),
                    host: "a.test".to_owned(),
                    navs: 0,
                },
            });
        };
        let mut st = BrowserState::default();
        for n in 1..=4 {
            open(&mut st, n, Life::Background);
            begin(&mut st, n);
        }
        assert_eq!(st.picks.len(), 4);
        // Navigation, a closed tab, a lost view, and the end itself each take one.
        st.apply(&Event::TabNavigated {
            id: TabId(1),
            url: emblem_primitives::SiteUrl::parse("https://b.test/").unwrap(),
        });
        st.apply(&Event::TabClosed(TabId(2)));
        st.apply(&Event::TabLife {
            id: TabId(3),
            life: Life::Sleeping,
            surface: None,
        });
        assert_eq!(st.picks.keys().map(|t| t.0).collect::<Vec<_>>(), [4]);
        st.apply(&Event::PickEnded { tab: TabId(4) });
        assert!(st.picks.is_empty());
        // The end of a pick that is not there changes nothing.
        st.apply(&Event::PickEnded { tab: TabId(9) });
    }

    #[test]
    fn a_new_state_is_empty_with_default_settings() {
        let st = BrowserState::default();
        assert!(st.strip.tabs.is_empty());
        assert_eq!(st.strip.selected, None);
        assert_eq!(st.settings, Settings::default());
        assert_eq!(st.pressure, Pressure::Normal);
        assert!(!st.world_is_test);
        assert!(!st.kill_for_test);
        assert!(!st.sheets_missing);
        assert!(!st.pip_missing);
        assert!(!st.reader_missing);
        assert!(!st.content_rules_missing);
        assert!(!st.can_clear_site_data);
        assert!(st.shield_test_extra.is_empty());
        let mut st = st;
        assert_eq!(st.ids.next_tab(), TabId(1));
    }

    #[test]
    fn tab_events_change_the_strip() {
        let mut st = BrowserState::default();
        for n in 1..=3 {
            open(&mut st, n, Life::Record);
        }
        assert_eq!(ids(&st.strip), [1, 2, 3]);

        st.apply(&Event::TabSelected {
            id: TabId(2),
            at: Millis(10),
        });
        assert_eq!(st.strip.selected, Some(TabId(2)));

        // A new tab opens after the selected one.
        open(&mut st, 4, Life::Record);
        assert_eq!(ids(&st.strip), [1, 2, 4, 3]);

        st.apply(&Event::TabMoved {
            id: TabId(4),
            to: 0,
        });
        assert_eq!(ids(&st.strip), [4, 1, 2, 3]);

        st.apply(&Event::TabPinned {
            id: TabId(3),
            pinned: true,
        });
        assert_eq!(ids(&st.strip), [3, 4, 1, 2]);
        assert!(st.strip.get(TabId(3)).unwrap().pinned);
        st.apply(&Event::TabPinned {
            id: TabId(3),
            pinned: false,
        });
        // An unpinned tab lands first among the unpinned ones.
        assert_eq!(ids(&st.strip), [3, 4, 1, 2]);
        assert!(!st.strip.get(TabId(3)).unwrap().pinned);

        st.apply(&Event::TabNavigated {
            id: TabId(1),
            url: url("https://example.com/"),
        });
        st.apply(&Event::TabTitle {
            id: TabId(1),
            title: "Example".to_owned(),
        });
        let hold = Hold {
            audio: true,
            ..Hold::default()
        };
        st.apply(&Event::TabHold { id: TabId(1), hold });
        let t = st.strip.get(TabId(1)).unwrap();
        assert_eq!(t.url, Some(url("https://example.com/")));
        assert_eq!(t.title, "Example");
        assert_eq!(t.hold, hold);

        st.apply(&Event::TabClosed(TabId(2)));
        assert_eq!(ids(&st.strip), [3, 4, 1]);
        // The selected tab was closed: with no tab to its right, the one on its left is selected.
        assert_eq!(st.strip.selected, Some(TabId(1)));
    }

    #[test]
    fn icons_are_kept_for_normal_and_bench_tabs_never_for_private_ones() {
        use crate::icons::{IconKey, test_png};
        use crate::tabs::TabOrigin;
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let mut private = tab(2, Life::Record, 0);
        private.private = true;
        st.apply(&Event::TabOpened(private));
        let mut bench = tab(3, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        st.apply(&Event::TabOpened(bench));
        let stored = |tab: u64, site: &str| Event::IconStored {
            tab: TabId(tab),
            key: IconKey::of(&url(site)).unwrap(),
            png: test_png(),
            at: Millis(1),
        };
        st.apply(&stored(1, "https://normal.test/"));
        st.apply(&stored(2, "https://private.test/"));
        st.apply(&stored(3, "https://bench.test/"));
        st.apply(&stored(99, "https://ghost.test/"));
        let keys: Vec<&str> = st.icons.keys().map(IconKey::as_str).collect();
        assert_eq!(keys, ["https://bench.test:443", "https://normal.test:443"]);
        // Only the normal tab's icon is on disk.
        let saved: Vec<&str> = st.icons_persisted.iter().map(IconKey::as_str).collect();
        assert_eq!(saved, ["https://normal.test:443"]);
    }

    /// The icon of `site` stored for tab `tab`, `bytes` long, at `at`.
    fn icon_of(tab: u64, site: &str, bytes: usize, at: u64) -> Event {
        use crate::icons::{IconKey, test_png_of_len};
        Event::IconStored {
            tab: TabId(tab),
            key: IconKey::of(&url(site)).unwrap(),
            png: test_png_of_len(bytes),
            at: Millis(at),
        }
    }

    fn icon_bytes(st: &BrowserState) -> usize {
        st.icons.values().map(|p| p.bytes().len()).sum()
    }

    #[test]
    fn icons_stored_in_a_run_stay_within_the_count_cap_and_the_newest_stay() {
        use crate::icons::{ICON_CAP, IconKey};
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let sites = 3_000_u64;
        for i in 0..sites {
            st.apply(&icon_of(1, &format!("https://h{i}.test/"), 200, i));
        }
        assert_eq!(st.icons.len(), ICON_CAP);
        assert_eq!(st.icons_persisted.len(), ICON_CAP);
        let key = |i: u64| IconKey::of(&url(&format!("https://h{i}.test/"))).unwrap();
        // The newest 2,000 are here, the oldest 1,000 are not.
        let first_kept = sites - u64::try_from(ICON_CAP).unwrap();
        for i in 0..sites {
            let kept = i >= first_kept;
            assert_eq!(st.icons.contains_key(&key(i)), kept, "site {i}");
            assert_eq!(st.icons_persisted.contains(&key(i)), kept, "site {i}");
        }
    }

    #[test]
    fn icons_stored_in_a_run_stay_within_the_byte_budget() {
        use crate::icons::{ICON_BYTES_BUDGET, ICON_CAP, IconKey, MAX_ICON_BYTES};
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        // 400 icons of the largest size a page can have: 25 MiB if nothing held them back.
        for i in 0..400_u64 {
            st.apply(&icon_of(
                1,
                &format!("https://big{i}.test/"),
                MAX_ICON_BYTES,
                i,
            ));
        }
        assert!(
            icon_bytes(&st) <= ICON_BYTES_BUDGET,
            "{} bytes",
            icon_bytes(&st)
        );
        assert!(st.icons.len() < ICON_CAP);
        // Still as many as the budget allows, and they are the newest.
        assert_eq!(st.icons.len(), ICON_BYTES_BUDGET / MAX_ICON_BYTES);
        let newest = IconKey::of(&url("https://big399.test/")).unwrap();
        let oldest = IconKey::of(&url("https://big0.test/")).unwrap();
        assert!(st.icons.contains_key(&newest));
        assert!(!st.icons.contains_key(&oldest));
    }

    #[test]
    fn the_sites_an_icon_dropped_are_named_for_the_store_only_when_they_were_in_it() {
        use crate::icons::{ICON_CAP, IconKey};
        use crate::tabs::TabOrigin;
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let mut bench = tab(2, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        st.apply(&Event::TabOpened(bench));
        // A bench tab's icon is the oldest: in memory, never in the store.
        st.apply(&icon_of(2, "https://bench.test/", 200, 0));
        // The sites `h1` to `h1999` fill the 2,000 with the bench icon; the first of them is `h1`.
        for i in 1..u64::try_from(ICON_CAP).unwrap() {
            st.apply(&icon_of(1, &format!("https://h{i}.test/"), 200, i));
            assert!(st.icons_dropped.is_empty());
        }
        assert_eq!(st.icons.len(), ICON_CAP);
        // One more: the bench icon goes, and it had no row.
        st.apply(&icon_of(1, "https://next0.test/", 200, 5_000));
        assert!(st.icons_dropped.is_empty());
        assert!(
            !st.icons
                .contains_key(&IconKey::of(&url("https://bench.test/")).unwrap())
        );
        // One more: the oldest stored site goes, and it had one.
        st.apply(&icon_of(1, "https://next1.test/", 200, 5_001));
        let gone: Vec<&str> = st.icons_dropped.iter().map(IconKey::as_str).collect();
        assert_eq!(gone, ["https://h1.test:443"]);
        // The list is the last event's: an event that drops nothing empties it.
        st.apply(&icon_of(1, "https://next1.test/", 200, 5_002));
        assert!(st.icons_dropped.is_empty());
        // The recency of a site that is gone is gone with it.
        assert!(
            st.icon_recency
                .of(&IconKey::of(&url("https://h0.test/")).unwrap())
                == 0
        );
    }

    #[test]
    fn a_visited_site_keeps_its_icon_longer_than_one_that_was_only_stored() {
        use crate::icons::{ICON_CAP, IconKey};
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        for i in 0..u64::try_from(ICON_CAP).unwrap() {
            st.apply(&icon_of(1, &format!("https://h{i}.test/"), 200, i));
        }
        // The oldest site is visited again: it is now the most recent one.
        st.apply(&Event::Visited {
            tab: TabId(1),
            url: url("https://h0.test/page"),
            title: String::new(),
            at: Millis(9_000),
        });
        st.apply(&icon_of(1, "https://next.test/", 200, 9_001));
        let has = |site: &str| st.icons.contains_key(&IconKey::of(&url(site)).unwrap());
        assert!(has("https://h0.test/"));
        assert!(!has("https://h1.test/"));
        assert_eq!(st.icons.len(), ICON_CAP);
    }

    #[test]
    fn a_private_tabs_visit_does_not_make_an_icon_younger() {
        use crate::icons::{ICON_CAP, IconKey};
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let mut private = tab(2, Life::Record, 0);
        private.private = true;
        st.apply(&Event::TabOpened(private));
        for i in 0..u64::try_from(ICON_CAP).unwrap() {
            st.apply(&icon_of(1, &format!("https://h{i}.test/"), 200, i));
        }
        st.apply(&Event::Visited {
            tab: TabId(2),
            url: url("https://h0.test/page"),
            title: String::new(),
            at: Millis(9_000),
        });
        st.apply(&icon_of(1, "https://next.test/", 200, 9_001));
        assert!(
            !st.icons
                .contains_key(&IconKey::of(&url("https://h0.test/")).unwrap())
        );
    }

    /// A download row of `state` started at `at`.
    fn download_row(state: crate::downloads::DownloadState, at: u64) -> crate::DownloadEntry {
        crate::DownloadEntry {
            name: format!("f{at}.bin"),
            from: Some(url("https://a.example/f.bin")),
            path: format!("/d/f{at}.bin"),
            at: Millis(at),
            state,
            done: 1,
            total: Some(1),
            private: false,
            no_pause: false,
            held: None,
        }
    }

    fn start_download(st: &mut BrowserState, tab: u64, n: u64, state: crate::DownloadState) {
        st.apply(&Event::DownloadStarted {
            tab: TabId(tab),
            id: emblem_primitives::DownloadId(n),
            entry: download_row(state, n),
        });
    }

    #[test]
    fn downloads_started_in_a_run_stay_within_the_cap_and_the_oldest_finished_go_first() {
        use crate::DownloadState::{Cancelled, Failed, Finished, Running};
        use crate::downloads::DOWNLOAD_CAP;
        use emblem_primitives::DownloadId;
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        // Row 1 is the oldest and failed; rows 2 and up finished; row 3 is cancelled; 4 is running.
        start_download(&mut st, 1, 1, Failed { resumable: false });
        start_download(&mut st, 1, 2, Finished);
        start_download(&mut st, 1, 3, Cancelled);
        start_download(&mut st, 1, 4, Running);
        for n in 5..=u64::try_from(DOWNLOAD_CAP).unwrap() {
            start_download(&mut st, 1, n, Finished);
        }
        assert_eq!(st.downloads.entries.len(), DOWNLOAD_CAP);
        assert!(st.downloads_dropped.is_empty());
        // One more: the oldest FINISHED row goes (2), not the older failed one, nor the running one.
        start_download(&mut st, 1, 10_000, Running);
        assert_eq!(st.downloads.entries.len(), DOWNLOAD_CAP);
        assert!(!st.downloads.entries.contains_key(&DownloadId(2)));
        assert!(st.downloads.entries.contains_key(&DownloadId(1)));
        assert!(st.downloads.entries.contains_key(&DownloadId(4)));
        assert!(st.downloads.entries.contains_key(&DownloadId(10_000)));
        assert!(!st.downloads.written.contains(&DownloadId(2)));
        assert_eq!(st.downloads_dropped, [DownloadId(2)]);
        // The list is the last event's.
        start_download(&mut st, 1, 10_001, Running);
        assert_eq!(st.downloads_dropped, [DownloadId(5)]);
    }

    #[test]
    fn three_thousand_downloads_started_leave_a_thousand_and_never_a_running_one_out() {
        use crate::DownloadState::Running;
        use crate::downloads::DOWNLOAD_CAP;
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        for n in 1..=3_000_u64 {
            start_download(&mut st, 1, n, Running);
            // Each is over before the next: the rows are finished ones, and the oldest go.
            st.apply(&Event::DownloadChanged {
                id: emblem_primitives::DownloadId(n),
                state: crate::DownloadState::Finished,
            });
        }
        assert_eq!(st.downloads.entries.len(), DOWNLOAD_CAP);
        assert_eq!(st.downloads.written.len(), DOWNLOAD_CAP);
        let oldest = st.downloads.entries.keys().next().map(|id| id.0);
        assert_eq!(oldest, Some(2_001));
        // With nothing but running rows there is nothing to drop: they all stay (a view holds 16).
        let mut busy = BrowserState::default();
        open(&mut busy, 1, Life::Record);
        for n in 1..=(u64::try_from(DOWNLOAD_CAP).unwrap() + 5) {
            start_download(&mut busy, 1, n, Running);
        }
        assert_eq!(busy.downloads.entries.len(), DOWNLOAD_CAP + 5);
        assert!(busy.downloads_dropped.is_empty());
    }

    /// Whole-branch review WC-1: the commonest instance of the C9 race is a FIRST visit: the person types
    /// a site the history does not have, clears while it loads, it commits after the clear (its
    /// `Visited` is swallowed by the in-flight rule, `before_clear`), and its icon lands. The clear took
    /// no row of that site, so `icons_cleared` did not hold it and the icon was stored with no page
    /// behind it. A swallowed visit now puts its site in `icons_cleared`.
    #[test]
    fn the_icon_of_a_first_visit_that_was_loading_during_a_clear_is_not_stored() {
        use crate::icons::IconKey;
        let key = |site: &str| IconKey::of(&url(site)).unwrap();
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        st.apply(&Event::TabLoadBegan {
            id: TabId(1),
            at: Millis(100),
        });
        st.apply(&Event::HistoryCleared {
            since: Millis(0),
            at: Millis(500),
        });
        // The page commits after the clear: not a visit; and the site is not one to keep an icon for.
        st.apply(&visited(1, "https://new.test/page", "New", 900));
        assert!(st.history.is_empty());
        assert!(st.icon_is_stale(&key("https://new.test/"), Millis(950)));
        st.apply(&icon_of(1, "https://new.test/", 200, 950));
        assert!(st.icons.is_empty() && st.icons_persisted.is_empty());
        // A load that began after the clear is a visit, and its icon stores (the site is off the set).
        st.apply(&Event::TabLoadBegan {
            id: TabId(1),
            at: Millis(1_000),
        });
        st.apply(&visited(1, "https://new.test/page", "New", 1_100));
        assert!(!st.icon_is_stale(&key("https://new.test/"), Millis(1_150)));
        st.apply(&icon_of(1, "https://new.test/", 200, 1_150));
        assert!(st.icons_persisted.contains(&key("https://new.test/")));
        // A swallowed visit of a private tab adds nothing (it is no persisted tab's).
        let mut private = tab(2, Life::Record, 0);
        private.private = true;
        st.apply(&Event::TabOpened(private));
        st.apply(&Event::TabLoadBegan {
            id: TabId(2),
            at: Millis(100),
        });
        st.apply(&visited(2, "https://secret.test/page", "S", 1_200));
        assert!(st.icons_cleared.is_empty());
    }

    /// Whole-branch review WA-10 (b): a page that was loading when the person cleared the history has
    /// its icon fetched after the clear (stamped when it lands, so after `cleared_at`): for a site the
    /// clear took, with no page of it left in the history, it is not stored (it would be a row in the
    /// `icons` table with nothing behind it, written after the clear's compaction). A site that
    /// still has a page, one visited again after the clear, a bench tab's memory-only icon, and a
    /// site the clear did not touch store as before.
    #[test]
    fn an_icon_that_lands_after_a_clear_for_a_site_the_clear_took_is_not_stored() {
        use crate::icons::IconKey;
        use crate::tabs::TabOrigin;
        let key = |site: &str| IconKey::of(&url(site)).unwrap();
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let mut bench = tab(2, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        st.apply(&Event::TabOpened(bench));
        st.apply(&visited(1, "https://old.test/page", "Old", 100));
        st.apply(&visited(1, "https://taken.test/page", "Taken", 200));
        st.apply(&visited(1, "https://also-taken.test/page", "Also", 210));
        st.apply(&Event::HistoryCleared {
            since: Millis(150),
            at: Millis(1_000),
        });
        // Landing after the clear (`at` 1,001), for the sites the clear took: not stored.
        assert!(st.icon_is_stale(&key("https://taken.test/"), Millis(1_001)));
        st.apply(&icon_of(1, "https://taken.test/", 200, 1_001));
        assert!(!st.icons.contains_key(&key("https://taken.test/")));
        assert!(st.icons_persisted.is_empty());
        // Stamped before the clear, for a site with no page at all: the brief's own case.
        st.apply(&icon_of(1, "https://never-visited.test/", 200, 900));
        assert!(!st.icons.contains_key(&key("https://never-visited.test/")));
        // The site that still has a page, and a site the clear did not touch (no clear in its way,
        // stamped after it): stored.
        st.apply(&icon_of(1, "https://old.test/", 200, 1_002));
        assert!(st.icons.contains_key(&key("https://old.test/")));
        st.apply(&icon_of(1, "https://fresh.test/", 200, 1_003));
        assert!(st.icons.contains_key(&key("https://fresh.test/")));
        // A bench tab's icon is memory only, and its pages are never in the history: kept.
        st.apply(&icon_of(2, "https://taken.test/", 200, 1_004));
        assert!(st.icons.contains_key(&key("https://taken.test/")));
        assert!(!st.icons_persisted.contains(&key("https://taken.test/")));
        let mut again = st.clone();
        // Visited again after the clear: the site has a page, and its icon stores.
        again.apply(&visited(1, "https://also-taken.test/page", "Again", 2_000));
        assert!(!again.icon_is_stale(&key("https://also-taken.test/"), Millis(2_001)));
        again.apply(&icon_of(1, "https://also-taken.test/", 200, 2_001));
        assert!(
            again
                .icons_persisted
                .contains(&key("https://also-taken.test/"))
        );
    }

    /// Whole-branch review WA-9: icons loaded at start carry the order the store ranked them in
    /// (`IconRecency::seeded`, the most recent last), so the first evictions drop the least recently
    /// used, not the smallest key. Here the least recent is the LARGEST key.
    #[test]
    fn a_profile_loaded_at_the_cap_evicts_the_least_recently_used_not_the_smallest_key() {
        use crate::icons::{ICON_CAP, IconKey, IconRecency, test_png};
        let key = |i: usize| IconKey::of(&url(&format!("https://h{i:05}.test/"))).unwrap();
        // Loaded: 2,000 sites; the store ranked them h01999 (least recent) .. h00000 (most recent).
        let ranked_oldest_first: Vec<IconKey> = (0..ICON_CAP).rev().map(key).collect();
        let mut st = BrowserState::default();
        for k in &ranked_oldest_first {
            st.icons.insert(k.clone(), test_png());
            st.icons_persisted.insert(k.clone());
        }
        st.icon_recency = IconRecency::seeded(&ranked_oldest_first);
        open(&mut st, 1, Life::Record);
        st.apply(&icon_of(1, "https://fresh.test/", 200, 1));
        assert_eq!(st.icons.len(), ICON_CAP);
        assert_eq!(
            st.icons_dropped,
            [key(ICON_CAP - 1)],
            "the least recent goes"
        );
        assert!(
            st.icons.contains_key(&key(0)),
            "the smallest key stays: it was used last"
        );
        // The next one drops the next least recent.
        st.apply(&icon_of(1, "https://fresher.test/", 200, 2));
        assert_eq!(st.icons_dropped, [key(ICON_CAP - 2)]);
        // Without the order (a state that was not seeded) the smallest keys go: the behaviour this
        // replaces, kept as the fallback for icons nobody ranked.
        let mut plain = BrowserState::default();
        for k in &ranked_oldest_first {
            plain.icons.insert(k.clone(), test_png());
            plain.icons_persisted.insert(k.clone());
        }
        open(&mut plain, 1, Life::Record);
        plain.apply(&icon_of(1, "https://fresh.test/", 200, 1));
        assert_eq!(plain.icons_dropped, [key(0)]);
    }

    /// Whole-branch review WA-8: an event that is not written (a bench tab's) must not drop a row that
    /// is in the file from memory, or its delete never reaches the store and the row is a ghost that
    /// neither a clear nor the list knows. It goes for the rows that are not in the file; a row that
    /// is, goes only with an event that is written.
    #[test]
    fn a_bench_tabs_icon_at_the_cap_drops_no_stored_icon() {
        use crate::icons::{ICON_CAP, IconKey};
        use crate::tabs::TabOrigin;
        let cap = u64::try_from(ICON_CAP).unwrap();
        let key = |site: &str| IconKey::of(&url(site)).unwrap();
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let mut bench = tab(2, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        st.apply(&Event::TabOpened(bench));
        // 1,990 stored icons, then ten of a bench tab's (memory only): the cache is full.
        for i in 0..cap - 10 {
            st.apply(&icon_of(1, &format!("https://h{i}.test/"), 200, i));
        }
        for i in 0..10_u64 {
            st.apply(&icon_of(
                2,
                &format!("https://bench{i}.test/"),
                200,
                5_000 + i,
            ));
        }
        assert_eq!(
            (st.icons.len(), st.icons_persisted.len()),
            (ICON_CAP, ICON_CAP - 10)
        );
        // One more of the bench tab's: the oldest bench icon goes, not a stored one, and nothing
        // is carried for the store.
        st.apply(&icon_of(2, "https://bench-next.test/", 200, 6_000));
        assert_eq!(
            (st.icons.len(), st.icons_persisted.len()),
            (ICON_CAP, ICON_CAP - 10)
        );
        assert!(st.icons.contains_key(&key("https://h0.test/")));
        assert!(!st.icons.contains_key(&key("https://bench0.test/")));
        assert!(st.icons.contains_key(&key("https://bench-next.test/")));
        assert!(st.icons_dropped.is_empty());
        // With no bench icon to drop, the bench tab's new icon is the one that is not kept: the
        // stored ones stay.
        let mut full = BrowserState::default();
        open(&mut full, 1, Life::Record);
        let mut bench = tab(2, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        full.apply(&Event::TabOpened(bench));
        for i in 0..cap {
            full.apply(&icon_of(1, &format!("https://h{i}.test/"), 200, i));
        }
        full.apply(&icon_of(2, "https://bench.test/", 200, 9_000));
        assert_eq!(
            (full.icons.len(), full.icons_persisted.len()),
            (ICON_CAP, ICON_CAP)
        );
        assert!(full.icons.contains_key(&key("https://h0.test/")));
        assert!(!full.icons.contains_key(&key("https://bench.test/")));
        assert!(full.icons_dropped.is_empty());
        // A stored icon's event still drops the oldest of all, and carries it.
        full.apply(&icon_of(1, "https://new.test/", 200, 9_001));
        assert_eq!(full.icons_dropped, [key("https://h0.test/")]);
    }

    /// WA-8 for downloads: a bench tab's download at the cap drops no row that is in the file.
    #[test]
    fn a_bench_tabs_download_at_the_cap_drops_no_stored_row() {
        use crate::DownloadState::{Finished, Running};
        use crate::downloads::DOWNLOAD_CAP;
        use crate::tabs::TabOrigin;
        use emblem_primitives::DownloadId;
        let cap = u64::try_from(DOWNLOAD_CAP).unwrap();
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let mut bench = tab(2, Life::Record, 0);
        bench.origin = TabOrigin::Bench;
        st.apply(&Event::TabOpened(bench));
        for n in 1..=cap {
            start_download(&mut st, 1, n, Finished);
        }
        assert_eq!(
            (st.downloads.entries.len(), st.downloads.written.len()),
            (DOWNLOAD_CAP, DOWNLOAD_CAP)
        );
        // A bench tab's download starts: no stored row is dropped, so none is left a ghost in the
        // file; the list is one over while that one runs.
        start_download(&mut st, 2, 10_000, Running);
        assert!(st.downloads_dropped.is_empty());
        assert_eq!(st.downloads.written.len(), DOWNLOAD_CAP);
        assert!(st.downloads.entries.contains_key(&DownloadId(1)));
        assert!(st.downloads.entries.contains_key(&DownloadId(10_000)));
        // It is over; the next bench download drops it (a row that is not in the file) rather than a
        // stored one.
        st.apply(&Event::DownloadChanged {
            id: DownloadId(10_000),
            state: Finished,
        });
        start_download(&mut st, 2, 10_001, Running);
        assert!(st.downloads_dropped.is_empty());
        assert!(!st.downloads.entries.contains_key(&DownloadId(10_000)));
        assert!(st.downloads.entries.contains_key(&DownloadId(1)));
        assert_eq!(st.downloads.entries.len(), DOWNLOAD_CAP + 1);
        // A stored download's event drops the oldest stored rows, as many as the list is over by (the
        // bench download that still runs counts), and carries them.
        start_download(&mut st, 1, 10_002, Running);
        assert_eq!(st.downloads_dropped, [DownloadId(1), DownloadId(2)]);
        assert!(!st.downloads.written.contains(&DownloadId(1)));
        assert_eq!(st.downloads.entries.len(), DOWNLOAD_CAP);
    }

    #[test]
    fn events_about_unknown_tabs_change_nothing() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let before = st.strip.clone();
        let ghost = TabId(99);
        for e in [
            Event::TabClosed(ghost),
            Event::TabSelected {
                id: ghost,
                at: Millis(1),
            },
            Event::TabMoved { id: ghost, to: 0 },
            Event::TabPinned {
                id: ghost,
                pinned: true,
            },
            Event::TabNavigated {
                id: ghost,
                url: url("https://a.com/"),
            },
            Event::TabTitle {
                id: ghost,
                title: "x".to_owned(),
            },
            Event::TabLife {
                id: ghost,
                life: Life::Active,
                surface: Some(SurfaceId(1)),
            },
            Event::TabHold {
                id: ghost,
                hold: Hold::default(),
            },
        ] {
            st.apply(&e);
            assert_eq!(st.strip, before, "{e:?}");
        }
    }

    #[test]
    fn tab_life_sets_the_life_and_the_surface() {
        // Tab 1 is selected; tab 2 is not.
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        open(&mut st, 2, Life::Record);
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(0),
        });
        let life_event = |n, life, surface| Event::TabLife {
            id: TabId(n),
            life,
            surface,
        };
        let surface = |st: &BrowserState, n| st.strip.get(TabId(n)).unwrap().surface;

        st.apply(&life_event(1, Life::Active, Some(SurfaceId(7))));
        assert_eq!(life(&st, 1), Life::Active);
        assert_eq!(surface(&st, 1), Some(SurfaceId(7)));

        st.apply(&life_event(2, Life::Background, Some(SurfaceId(8))));
        assert_eq!(life(&st, 2), Life::Background);
        assert_eq!(surface(&st, 2), Some(SurfaceId(8)));
        // Still has a view and no new surface: the surface stays.
        st.apply(&life_event(2, Life::Background, None));
        assert_eq!(life(&st, 2), Life::Background);
        assert_eq!(surface(&st, 2), Some(SurfaceId(8)));
        // No view any more: the surface goes, even if one is named.
        st.apply(&life_event(2, Life::Sleeping, Some(SurfaceId(9))));
        assert_eq!(life(&st, 2), Life::Sleeping);
        assert_eq!(surface(&st, 2), None);
        st.apply(&life_event(
            2,
            Life::Crashed {
                auto_reloaded: true,
            },
            None,
        ));
        assert_eq!(
            life(&st, 2),
            Life::Crashed {
                auto_reloaded: true
            }
        );
        assert_eq!(surface(&st, 2), None);
    }

    #[test]
    fn stale_active_for_unselected_tab_becomes_background() {
        // The person selects B (a Record tab) and the engine starts creating its view; before
        // that finishes they select C. B's `TabLife Active` arrives late.
        let mut st = BrowserState::default();
        for n in 1..=3 {
            open(&mut st, n, Life::Record);
        }
        let (b, c) = (TabId(2), TabId(3));
        st.apply(&Event::TabSelected {
            id: b,
            at: Millis(0),
        });
        st.apply(&Event::TabSelected {
            id: c,
            at: Millis(1000),
        });
        st.apply(&Event::TabLife {
            id: c,
            life: Life::Active,
            surface: Some(SurfaceId(30)),
        });
        st.apply(&Event::TabLife {
            id: b,
            life: Life::Active,
            surface: Some(SurfaceId(20)),
        });

        // B has its view but is off screen: Background, not a second Active.
        assert_eq!(life(&st, 2), Life::Background);
        assert_eq!(st.strip.get(b).unwrap().surface, Some(SurfaceId(20)));
        assert_eq!(life(&st, 3), Life::Active);
        let active = st.strip.tabs.iter().filter(|t| t.life == Life::Active);
        assert_eq!(active.count(), 1);

        // And the timer can see it: B was left at 1000 ms, so it sleeps 15 minutes later.
        let just_before = Millis(1000 + 899_999);
        assert_eq!(
            tick(&st.strip, just_before, &st.settings, Pressure::Normal),
            []
        );
        let due = Millis(1000 + 900_000);
        assert_eq!(
            tick(&st.strip, due, &st.settings, Pressure::Normal),
            [Transition::Sleep(b)]
        );
    }

    #[test]
    fn background_for_selected_tab_becomes_active() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(0),
        });
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Background,
            surface: Some(SurfaceId(5)),
        });
        assert_eq!(life(&st, 1), Life::Active);
        assert_eq!(st.strip.get(TabId(1)).unwrap().surface, Some(SurfaceId(5)));
    }

    #[test]
    fn selecting_stamps_the_last_use_of_both_tabs() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        open(&mut st, 2, Life::Background);
        open(&mut st, 3, Life::Background);
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(100),
        });
        st.apply(&Event::TabSelected {
            id: TabId(2),
            at: Millis(7_200_000),
        });
        let used = |n| st.strip.get(TabId(n)).unwrap().last_used;
        assert_eq!(used(1), Millis(7_200_000));
        assert_eq!(used(2), Millis(7_200_000));
        assert_eq!(used(3), Millis(0));
    }

    #[test]
    fn a_tab_left_after_two_hours_does_not_sleep_at_once() {
        // Tab 1 is on screen for two hours; its `last_used` is still the time it was opened.
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        open(&mut st, 2, Life::Background);
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(0),
        });
        let two_hours = Millis(2 * 60 * 60 * 1000);
        st.apply(&Event::TabSelected {
            id: TabId(2),
            at: two_hours,
        });
        let soon = Millis(two_hours.0 + 1000);
        assert_eq!(tick(&st.strip, soon, &st.settings, Pressure::Normal), []);
        // It sleeps 15 minutes after it was left.
        let later = Millis(two_hours.0 + 900_000);
        assert_eq!(
            tick(&st.strip, later, &st.settings, Pressure::Normal),
            [Transition::Sleep(TabId(1))]
        );
    }

    /// Tab 1 is a user tab, 2 is private, 3 is a bench tab.
    fn visit_state() -> BrowserState {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let mut private = tab(2, Life::Record, 0);
        private.private = true;
        st.apply(&Event::TabOpened(private));
        let mut bench = tab(3, Life::Record, 0);
        bench.origin = crate::tabs::TabOrigin::Bench;
        st.apply(&Event::TabOpened(bench));
        st
    }

    fn visited(tab: u64, u: &str, title: &str, at: u64) -> Event {
        Event::Visited {
            tab: TabId(tab),
            url: url(u),
            title: title.to_owned(),
            at: Millis(at),
        }
    }

    #[test]
    fn visited_from_a_user_tab_is_recorded() {
        let mut st = visit_state();
        let (strip, settings) = (st.strip.clone(), st.settings.clone());
        st.apply(&visited(1, "https://example.com/a#top", "Example", 5));
        st.apply(&visited(1, "https://example.com/a", "Example 2", 9));
        // Only the history changes.
        assert_eq!(st.strip, strip);
        assert_eq!(st.settings, settings);
        assert_eq!(st.history.len(), 1);
        let e = st.history.get(&url("https://example.com/a")).unwrap();
        assert_eq!(
            (e.count, e.last, e.title.as_str()),
            (2, Millis(9), "Example 2")
        );
    }

    #[test]
    fn visited_from_private_tab_not_recorded() {
        let mut st = visit_state();
        st.apply(&visited(2, "https://private-marker.test/", "secret", 5));
        assert!(st.history.is_empty());
        assert!(
            st.history
                .get(&url("https://private-marker.test/"))
                .is_none()
        );
        // Not in any form: the history serialises to nothing of it.
        assert!(
            !serde_json::to_string(&st.history)
                .unwrap()
                .contains("private-marker")
        );
    }

    fn titled(tab: u64, u: &str, title: &str) -> Event {
        Event::VisitTitled {
            tab: TabId(tab),
            url: url(u),
            title: title.to_owned(),
        }
    }

    #[test]
    fn visit_titled_sets_the_title_of_a_recorded_page_and_nothing_else() {
        let mut st = visit_state();
        // The page is committed before its title is known: a blank title, then the real one.
        st.apply(&visited(1, "https://example.com/a", "", 5));
        st.apply(&titled(1, "https://example.com/a#frag", "Page A"));
        let e = st.history.get(&url("https://example.com/a")).unwrap();
        assert_eq!(
            (e.count, e.last, e.title.as_str()),
            (1, Millis(5), "Page A")
        );
        // A blank title does not erase it; a page that has no entry does not get one.
        st.apply(&titled(1, "https://example.com/a", "  "));
        st.apply(&titled(1, "https://example.com/none", "Nope"));
        assert_eq!(st.history.len(), 1);
        assert_eq!(
            st.history.get(&url("https://example.com/a")).unwrap().title,
            "Page A"
        );
    }

    #[test]
    fn visit_titled_from_a_private_bench_or_unknown_tab_changes_nothing() {
        let mut st = visit_state();
        st.apply(&visited(1, "https://example.com/a", "Page A", 5));
        let before = st.history.clone();
        for tab in [2, 3, 99] {
            st.apply(&titled(tab, "https://example.com/a", "Changed"));
        }
        assert_eq!(st.history, before);
    }

    #[test]
    fn clear_history_wins_over_in_flight_visits() {
        let mut st = visit_state();
        st.apply(&visited(1, "https://example.com/old", "Old", 50));
        st.apply(&visited(1, "https://example.com/older", "Older", 5));
        // Tab 1's load began at 100; the person clears everything since 20 at 500.
        st.apply(&Event::TabLoadBegan {
            id: TabId(1),
            at: Millis(100),
        });
        st.apply(&Event::HistoryCleared {
            since: Millis(20),
            at: Millis(500),
        });
        let keys = |st: &BrowserState| st.history.entries.keys().cloned().collect::<Vec<_>>();
        assert_eq!(keys(&st), ["https://example.com/older"]);
        assert_eq!(st.cleared_at, Millis(500));
        // A view of the history can tell it changed: the count moves with every change, and not
        // for a visit that was not recorded.
        let rev = st.history_rev;
        st.apply(&visited(3, "https://example.com/ignored", "No", 100));
        assert_eq!(st.history_rev, rev);

        // The load that was in flight commits at 900: not a visit. A visit stamped before the
        // clear is not one either, whoever made it.
        st.apply(&visited(1, "https://example.com/slow", "Slow", 900));
        st.apply(&visited(2, "https://example.com/x", "X", 400));
        st.apply(&visited(1, "https://example.com/stamped", "Stamped", 499));
        assert_eq!(keys(&st), ["https://example.com/older"]);
        // Its title is for a page the history does not have: nothing comes back.
        st.apply(&titled(1, "https://example.com/slow", "Slow title"));
        assert_eq!(keys(&st), ["https://example.com/older"]);

        // A newer commit is a visit again: from a load that began after the clear, or from a
        // page that navigates itself (the one before has been taken; nothing is in flight).
        st.apply(&Event::TabLoadBegan {
            id: TabId(1),
            at: Millis(600),
        });
        st.apply(&visited(1, "https://example.com/new", "New", 700));
        st.apply(&visited(1, "https://example.com/link", "Link", 800));
        st.apply(&visited(1, "https://example.com/same-ms", "Same", 500));
        assert_eq!(
            keys(&st),
            [
                "https://example.com/link",
                "https://example.com/new",
                "https://example.com/older",
                "https://example.com/same-ms"
            ]
        );
        // The clear moves forward only: an older clear (a clock that went back) does not let an
        // in-flight visit through.
        st.apply(&Event::HistoryCleared {
            since: Millis(0),
            at: Millis(300),
        });
        assert_eq!(st.cleared_at, Millis(500));
        assert!(st.history.is_empty());
    }

    #[test]
    fn a_load_that_ends_without_a_commit_leaves_no_stamp() {
        let mut st = visit_state();
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(0),
        });
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Active,
            surface: Some(SurfaceId(1)),
        });
        st.apply(&Event::TabLoadBegan {
            id: TabId(1),
            at: Millis(10),
        });
        assert_eq!(st.strip.get(TabId(1)).unwrap().load_began, Some(Millis(10)));
        st.apply(&Event::TabLoading {
            id: TabId(1),
            loading: false,
        });
        assert_eq!(st.strip.get(TabId(1)).unwrap().load_began, None);
        // A stamp for a tab that is not there changes nothing.
        st.apply(&Event::TabLoadBegan {
            id: TabId(99),
            at: Millis(10),
        });
    }

    #[test]
    fn history_removed_takes_one_page_and_cleared_takes_the_range() {
        let mut st = visit_state();
        st.apply(&visited(1, "https://a.example/", "A", 10));
        st.apply(&visited(1, "https://b.example/", "B", 20));
        st.apply(&visited(1, "https://c.example/", "C", 30));
        st.apply(&Event::HistoryRemoved {
            key: "https://b.example/".to_owned(),
        });
        st.apply(&Event::HistoryRemoved {
            key: "https://never.example/".to_owned(),
        });
        assert_eq!(st.history.len(), 2);
        // Last visited at or after `since` goes.
        st.apply(&Event::HistoryCleared {
            since: Millis(30),
            at: Millis(100),
        });
        assert_eq!(
            st.history.entries.keys().collect::<Vec<_>>(),
            ["https://a.example/"]
        );
    }

    #[test]
    fn clear_history_drops_reopen_list() {
        // A tab closed a minute ago can be reopened (⇧⌘T) until the history is cleared: the
        // closed list holds addresses, and a clear of any range forgets all of it (the entries
        // have no date to cut by).
        for since in [Millis(900), Millis(0)] {
            let mut st = visit_state();
            st.apply(&Event::TabClosed(TabId(1)));
            assert_eq!(st.strip.closed.len(), 1, "a closed tab can be reopened");
            st.apply(&Event::HistoryCleared {
                since,
                at: Millis(1_000),
            });
            assert!(st.strip.closed.is_empty(), "{since:?}");
            assert_eq!(st.strip.reopen(), None, "{since:?}");
        }
        // A clear takes the open tabs' own state nowhere: they stay.
        let mut st = visit_state();
        st.apply(&Event::HistoryCleared {
            since: Millis(0),
            at: Millis(1_000),
        });
        assert_eq!(st.strip.tabs.len(), 3);
    }

    #[test]
    fn a_clear_drops_icons_of_sites_with_no_page_left_and_the_origins_of_downloads_in_its_range() {
        use crate::downloads::{DownloadEntry, DownloadState};
        use crate::icons::IconKey;
        let mut st = visit_state();
        let png = crate::icons::test_png();
        let (a, b) = (
            IconKey::of(&url("https://a.example/")).unwrap(),
            IconKey::of(&url("https://b.example/")).unwrap(),
        );
        st.icons.insert(a.clone(), png.clone());
        st.icons.insert(b.clone(), png);
        st.icons_persisted.extend([a.clone(), b.clone()]);
        st.downloads.entries.insert(
            emblem_primitives::DownloadId(1),
            DownloadEntry {
                name: "f".to_owned(),
                from: Some(url("https://a.example/f")),
                path: "/d/f".to_owned(),
                at: Millis(1),
                state: DownloadState::Finished,
                done: 1,
                total: Some(1),
                private: false,
                no_pause: false,
                held: None,
            },
        );
        st.apply(&visited(1, "https://a.example/", "A", 10));
        st.apply(&visited(1, "https://b.example/", "B", 20));
        // A range takes the icon of a site with no page left in the history (`b`'s only page was
        // visited at 20), keeps that of a site a page of the history that is left is on (`a`'s,
        // at 10), and blanks the origin only of a download that started in the range (this one
        // started at 1).
        st.apply(&Event::HistoryCleared {
            since: Millis(15),
            at: Millis(100),
        });
        let sites: Vec<&IconKey> = st.icons.keys().collect();
        assert_eq!(sites, [&a]);
        assert_eq!(st.icons_persisted.iter().collect::<Vec<_>>(), [&a]);
        assert_eq!(st.icon_recency.of(&b), 0);
        assert!(
            st.downloads.entries[&emblem_primitives::DownloadId(1)]
                .from
                .is_some()
        );
        // A download that started in the range loses its origin, and keeps its row.
        let mut late = st.downloads.entries[&emblem_primitives::DownloadId(1)].clone();
        late.at = Millis(50);
        st.downloads
            .entries
            .insert(emblem_primitives::DownloadId(2), late);
        st.apply(&Event::HistoryCleared {
            since: Millis(40),
            at: Millis(150),
        });
        assert!(
            st.downloads.entries[&emblem_primitives::DownloadId(2)]
                .from
                .is_none()
        );
        assert!(
            st.downloads.entries[&emblem_primitives::DownloadId(1)]
                .from
                .is_some()
        );
        // Everything: no site is in the history, so no icon is kept, and no download knows
        // where it came from.
        st.apply(&Event::HistoryCleared {
            since: Millis(0),
            at: Millis(200),
        });
        assert!(st.icons.is_empty() && st.icons_persisted.is_empty());
        assert!(
            st.downloads.entries[&emblem_primitives::DownloadId(1)]
                .from
                .is_none()
        );
    }

    #[test]
    fn tab_loading_is_set_and_cleared_and_only_a_tab_with_a_view_loads() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        let loading = |st: &BrowserState| st.strip.get(TabId(1)).unwrap().loading;
        let set = |st: &mut BrowserState, on| {
            st.apply(&Event::TabLoading {
                id: TabId(1),
                loading: on,
            });
        };
        // No view: nothing loads.
        set(&mut st, true);
        assert!(!loading(&st));
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(0),
        });
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Active,
            surface: Some(SurfaceId(1)),
        });
        set(&mut st, true);
        assert!(loading(&st));
        set(&mut st, false);
        assert!(!loading(&st));
        // A life with no view clears it (the page is gone).
        set(&mut st, true);
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Sleeping,
            surface: None,
        });
        assert!(!loading(&st));
        // A tab that is not there changes nothing.
        st.apply(&Event::TabLoading {
            id: TabId(99),
            loading: true,
        });
        assert_eq!(st.strip.tabs.len(), 1);
        // A tab closed while loading comes back not loading (`reopen`).
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Active,
            surface: Some(SurfaceId(2)),
        });
        set(&mut st, true);
        st.apply(&Event::TabClosed(TabId(1)));
        assert!(!st.strip.closed[0].tab.loading);
    }

    #[test]
    fn visited_from_a_bench_tab_or_an_unknown_tab_is_not_recorded() {
        let mut st = visit_state();
        st.apply(&visited(3, "https://bench-marker.test/", "bench", 5));
        st.apply(&visited(99, "https://ghost-marker.test/", "ghost", 6));
        assert!(st.history.is_empty());
    }

    #[test]
    fn visited_is_judged_by_the_tab_at_the_time() {
        // A private tab that was closed before its visit arrives is still private.
        let mut st = visit_state();
        st.apply(&Event::TabClosed(TabId(2)));
        st.apply(&visited(2, "https://late-private.test/", "late", 5));
        assert!(st.history.is_empty());
        // And a user tab's visit arriving after the tab closed is still recorded.
        st.apply(&Event::TabClosed(TabId(1)));
        st.apply(&visited(1, "https://late-user.test/", "late", 6));
        assert_eq!(st.history.len(), 1);
    }

    #[test]
    fn visited_never_records_credentials() {
        let mut st = visit_state();
        st.apply(&visited(
            1,
            "https://user:s3cret@example.com/",
            "Example",
            5,
        ));
        assert!(
            !serde_json::to_string(&st.history)
                .unwrap()
                .contains("s3cret")
        );
        assert!(!format!("{:?}", st.history).contains("s3cret"));
    }

    #[test]
    fn shield_pause_and_settings_events_change_the_settings() {
        let mut st = BrowserState::default();
        let host = || "ads.example".to_owned();
        st.apply(&Event::ShieldPaused {
            host: host(),
            paused: true,
        });
        assert!(st.settings.shield_paused_hosts.contains("ads.example"));
        st.apply(&Event::ShieldPaused {
            host: host(),
            paused: false,
        });
        assert!(st.settings.shield_paused_hosts.is_empty());
        // Unpausing a host that is not paused is fine.
        st.apply(&Event::ShieldPaused {
            host: host(),
            paused: false,
        });

        let changed = Settings {
            sleep_after_ms: 1,
            ..Settings::default()
        };
        st.apply(&Event::SettingsChanged(changed.clone()));
        assert_eq!(st.settings, changed);
    }

    #[test]
    fn crash_reloaded_spends_the_reload_until_a_new_view() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(0),
        });
        let spent = |st: &BrowserState| st.strip.get(TabId(1)).unwrap().reload_spent;
        assert!(!spent(&st));
        st.apply(&Event::TabCrashReloaded(TabId(1)));
        assert!(spent(&st));
        assert_eq!(life(&st, 1), Life::Active, "the life is left alone");
        // A life change without a new surface keeps it spent.
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Active,
            surface: None,
        });
        assert!(spent(&st));
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Crashed {
                auto_reloaded: true,
            },
            surface: None,
        });
        assert!(spent(&st));
        // A new view clears it.
        st.apply(&Event::TabLife {
            id: TabId(1),
            life: Life::Active,
            surface: Some(SurfaceId(3)),
        });
        assert!(!spent(&st));
        // An unknown tab: nothing.
        let strip = st.strip.clone();
        st.apply(&Event::TabCrashReloaded(TabId(99)));
        assert_eq!(st.strip, strip);
    }

    #[test]
    fn a_reopened_tab_has_its_crash_reload_again() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        st.apply(&Event::TabCrashReloaded(TabId(1)));
        st.apply(&Event::TabClosed(TabId(1)));
        assert!(!st.strip.closed[0].tab.reload_spent);
    }

    #[test]
    fn pressure_changed_sets_the_pressure_and_nothing_else() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Background);
        let strip = st.strip.clone();
        st.apply(&Event::PressureChanged(Pressure::Critical));
        assert_eq!(st.pressure, Pressure::Critical);
        st.apply(&Event::PressureChanged(Pressure::Normal));
        assert_eq!(st.pressure, Pressure::Normal);
        assert_eq!(st.strip, strip);
        assert_eq!(st.settings, Settings::default());
    }

    #[test]
    fn sidebar_folded_is_session_only() {
        // The fold is this window's, this run's: the state starts unfolded, the event flips it and
        // nothing else (not the strip, not the settings), and the saved session carries no trace of
        // it, so a restored session starts unfolded unless the setting says otherwise.
        let mut st = BrowserState::default();
        assert!(!st.sidebar_folded);
        open(&mut st, 1, Life::Active);
        let strip = st.strip.clone();
        let session = crate::SessionDoc::capture(&st.strip);
        st.apply(&Event::SidebarFolded(true));
        assert!(st.sidebar_folded);
        st.apply(&Event::SidebarFolded(true));
        assert!(
            st.sidebar_folded,
            "folding a folded sidebar changes nothing"
        );
        assert_eq!(st.strip, strip);
        assert_eq!(st.settings, Settings::default());
        assert_eq!(crate::SessionDoc::capture(&st.strip), session);
        st.apply(&Event::SidebarFolded(false));
        assert!(!st.sidebar_folded);
        assert_eq!(
            Event::SidebarFolded(true).persistence(&st),
            Persistence::Never
        );
    }

    #[test]
    fn a_new_state_starts_folded_exactly_when_sidebar_hides_is_on() {
        let off = BrowserState::with_settings(Settings::default());
        assert!(!off.sidebar_folded);
        assert_eq!(off.settings, Settings::default());
        let mut settings = Settings::default();
        settings.flags.sidebar_hides = true;
        let on = BrowserState::with_settings(settings.clone());
        assert!(on.sidebar_folded);
        assert_eq!(on.settings, settings);
        // Nothing else of the state moves with the flag.
        assert_eq!(on.strip, off.strip);
        assert!(!BrowserState::default().sidebar_folded);
        // The flag is read at launch only: turning it on later does not fold a window that is open.
        let mut open_window = BrowserState::default();
        open_window.apply(&Event::SettingsChanged(settings));
        assert!(!open_window.sidebar_folded);
    }

    #[test]
    fn blocked_popups_are_listed_capped_taken_and_cleared_on_navigation() {
        use crate::popups::{BLOCKED_CAP, BlockedPopup};
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        let popup = |n: usize| BlockedPopup {
            id: emblem_primitives::PopupId(u64::try_from(n).unwrap()),
            url: Some(url(&format!("https://ads.example/{n}"))),
        };
        for n in 0..BLOCKED_CAP + 3 {
            st.apply(&Event::PopupBlocked {
                tab: TabId(1),
                popup: popup(n),
            });
        }
        let blocked = |st: &BrowserState| st.strip.get(TabId(1)).unwrap().blocked.clone();
        assert_eq!(blocked(&st).len(), BLOCKED_CAP);
        assert_eq!(blocked(&st)[0], popup(3));
        st.apply(&Event::PopupTaken {
            tab: TabId(1),
            id: emblem_primitives::PopupId(3),
        });
        assert_eq!(blocked(&st)[0], popup(4));
        // An id that is not listed (pushed out, or never there) changes nothing.
        st.apply(&Event::PopupTaken {
            tab: TabId(1),
            id: emblem_primitives::PopupId(0),
        });
        assert_eq!(blocked(&st).len(), BLOCKED_CAP - 1);
        // Both are runtime only.
        let e = Event::PopupBlocked {
            tab: TabId(1),
            popup: popup(0),
        };
        assert_eq!(e.persistence(&st), Persistence::Never);
        st.apply(&Event::TabNavigated {
            id: TabId(1),
            url: url("https://elsewhere.example/"),
        });
        assert!(blocked(&st).is_empty());
        // A closed tab keeps no list for `reopen`.
        st.apply(&Event::PopupBlocked {
            tab: TabId(1),
            popup: popup(0),
        });
        st.apply(&Event::TabClosed(TabId(1)));
        assert!(st.strip.closed[0].tab.blocked.is_empty());
    }

    #[test]
    fn an_allowed_popup_site_is_a_written_setting() {
        let mut st = BrowserState::default();
        let e = Event::PopupSiteAllowed {
            site: "example.com".to_owned(),
        };
        st.apply(&e);
        assert!(st.settings.popup_sites.contains("example.com"));
        assert_eq!(e.persistence(&st), Persistence::Always);
    }

    #[test]
    fn bookmarks_changed_replaces_the_tree_and_moves_the_revision() {
        use crate::BookmarkTree;
        let mut st = BrowserState::default();
        assert!(st.bookmarks.is_empty());
        let rev = st.bookmarks_rev;
        let mut tree = BookmarkTree::new();
        tree.add(BookmarkTree::BAR, "A", &url("https://a.example/"))
            .unwrap();
        st.apply(&Event::BookmarksChanged(Box::new(tree.clone())));
        assert_eq!(st.bookmarks, tree);
        assert_ne!(st.bookmarks_rev, rev);
    }

    #[test]
    fn the_kept_page_is_the_one_in_the_folder_a_new_bookmark_goes_in() {
        let mut st = BrowserState::default();
        let mut t = tab(1, Life::Record, 0);
        t.url = Some(url("https://a.example/"));
        st.apply(&Event::TabOpened(t));
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(1),
        });
        assert_eq!(st.kept_page(), None);

        let page = url("https://a.example/");
        let mut tree = BookmarkTree::new();
        let reading = tree.new_folder(BookmarkTree::ROOT, "Reading").unwrap();
        let in_reading = tree.add(reading, "A", &page).unwrap().id;
        let keep = |st: &mut BrowserState, tree: &BookmarkTree| {
            st.apply(&Event::BookmarksChanged(Box::new(tree.clone())));
        };
        keep(&mut st, &tree);
        assert_eq!(st.kept_page(), Some(in_reading));

        // Of several, the one ⇧⌘B would have made; which that is follows the bar's switch.
        let in_bar = tree.add(BookmarkTree::BAR, "A", &page).unwrap().id;
        let in_root = tree.add(BookmarkTree::ROOT, "A", &page).unwrap().id;
        keep(&mut st, &tree);
        st.settings.flags.bookmarks_bar = false;
        assert_eq!(st.kept_page(), Some(in_root));
        st.settings.flags.bookmarks_bar = true;
        assert_eq!(st.kept_page(), Some(in_bar));

        // Another page is not kept.
        st.apply(&Event::TabNavigated {
            id: TabId(1),
            url: url("https://a.example/other"),
        });
        assert_eq!(st.kept_page(), None);
    }

    #[test]
    fn a_private_tab_never_has_a_kept_page() {
        // R4: the window must not even show that the person keeps the page a private tab is on.
        let mut st = BrowserState::default();
        let page = url("https://a.example/");
        let mut t = tab(1, Life::Record, 0);
        t.private = true;
        t.url = Some(page.clone());
        st.apply(&Event::TabOpened(t));
        st.apply(&Event::TabSelected {
            id: TabId(1),
            at: Millis(1),
        });
        let mut tree = BookmarkTree::new();
        tree.add(BookmarkTree::BAR, "A", &page).unwrap();
        st.apply(&Event::BookmarksChanged(Box::new(tree)));
        assert_eq!(st.kept_page(), None);
        assert_eq!(
            page_to_keep(st.strip.selected_tab().unwrap()),
            Err("nothing from this tab is kept")
        );
    }

    #[test]
    fn clearing_history_leaves_the_bookmarks_alone() {
        // Bookmarks are not history: a clear takes pages, icons and download origins, and the
        // person's bookmarks (and the reopen list's pages are another matter) stay.
        use crate::BookmarkTree;
        let mut st = BrowserState::default();
        let mut tree = BookmarkTree::new();
        tree.add(BookmarkTree::BAR, "A", &url("https://a.example/"))
            .unwrap();
        st.apply(&Event::BookmarksChanged(Box::new(tree.clone())));
        st.history
            .record(&url("https://a.example/"), "A", Millis(10));
        let rev = st.bookmarks_rev;
        st.apply(&Event::HistoryCleared {
            since: Millis(0),
            at: Millis(20),
        });
        assert!(st.history.is_empty());
        assert_eq!(st.bookmarks, tree);
        assert_eq!(st.bookmarks_rev, rev);
    }

    // ---- reading mode (the kept pages) -----------------------------------------------------------

    fn reader_tab(n: u64, source: u64) -> crate::tabs::Tab {
        let mut t = tab(n, Life::Record, 0);
        t.url = Some(url(&format!("emblem://reader?tab={source}")));
        t
    }

    fn opened_reader(st: &mut BrowserState, tab_id: u64, source: u64, html: &str) {
        st.apply(&Event::TabOpened(reader_tab(tab_id, source)));
        st.apply(&Event::ReaderOpened {
            source: TabId(source),
            tab: TabId(tab_id),
            url: url("https://a.example/post"),
            html: html.to_owned(),
        });
    }

    #[test]
    fn a_reader_keeps_its_page_in_memory_until_the_tab_closes() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        opened_reader(&mut st, 2, 1, "<p>page</p>");
        let page = st.readers.of_source(TabId(1)).unwrap();
        assert_eq!((page.tab, page.html.as_str()), (TabId(2), "<p>page</p>"));
        assert_eq!(page.url, url("https://a.example/post"));
        assert_eq!(st.readers.of_tab(TabId(2)).unwrap().source, TabId(1));
        // The source going does not take the reader with it: it is an article of its own now.
        st.apply(&Event::TabClosed(TabId(1)));
        assert!(st.readers.of_tab(TabId(2)).is_some());
        // The reader's own tab closing frees the page.
        st.apply(&Event::TabClosed(TabId(2)));
        assert!(st.readers.of_tab(TabId(2)).is_none());
        assert!(st.readers.of_source(TabId(1)).is_none());
        assert_eq!(st.readers.len(), 0);
    }

    #[test]
    fn a_reader_of_the_same_source_replaces_the_page() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        opened_reader(&mut st, 2, 1, "one");
        st.apply(&Event::TabClosed(TabId(2)));
        opened_reader(&mut st, 3, 1, "two");
        assert_eq!(st.readers.len(), 1);
        assert_eq!(st.readers.of_source(TabId(1)).unwrap().html, "two");
    }

    #[test]
    fn a_page_for_a_tab_that_is_not_there_is_not_kept() {
        let mut st = BrowserState::default();
        st.apply(&Event::ReaderOpened {
            source: TabId(1),
            tab: TabId(9),
            url: url("https://a.example/"),
            html: "x".to_owned(),
        });
        assert_eq!(st.readers.len(), 0);
    }

    #[test]
    fn a_page_over_the_cap_is_not_kept() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        st.apply(&Event::TabOpened(reader_tab(2, 1)));
        st.apply(&Event::ReaderOpened {
            source: TabId(1),
            tab: TabId(2),
            url: url("https://a.example/"),
            html: "x".repeat(crate::reader::MAX_RENDERED_BYTES + 1),
        });
        assert_eq!(st.readers.len(), 0);
    }

    #[test]
    fn a_reader_tab_that_goes_to_another_page_is_a_tab_again() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        opened_reader(&mut st, 2, 1, "page");
        st.apply(&Event::TabNavigated {
            id: TabId(2),
            url: url("https://other.example/"),
        });
        assert_eq!(st.readers.len(), 0);
        assert!(!st.strip.get(TabId(2)).unwrap().is_reader());
        // A reader tab that "navigates" to its own address keeps its page.
        opened_reader(&mut st, 3, 1, "again");
        st.apply(&Event::TabNavigated {
            id: TabId(3),
            url: url("emblem://reader?tab=1"),
        });
        assert_eq!(st.readers.len(), 1);
    }

    #[test]
    fn each_navigation_of_a_tab_is_counted() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Active);
        let navs = |st: &BrowserState| st.strip.get(TabId(1)).unwrap().navs;
        assert_eq!(navs(&st), 0);
        for n in 1..=3 {
            st.apply(&Event::TabNavigated {
                id: TabId(1),
                url: url(&format!("https://a.example/{n}")),
            });
            assert_eq!(navs(&st), n);
        }
        // The same address again is another navigation: a reload that committed is a new document.
        st.apply(&Event::TabNavigated {
            id: TabId(1),
            url: url("https://a.example/3"),
        });
        assert_eq!(navs(&st), 4);
        // A title or a life changing is not.
        st.apply(&Event::TabTitle {
            id: TabId(1),
            title: "t".to_owned(),
        });
        assert_eq!(navs(&st), 4);
    }
    #[test]
    fn the_updaters_state_follows_its_event_and_starts_idle_and_off() {
        let mut st = BrowserState::default();
        assert_eq!(st.update.state, crate::update::UpdateState::Idle);
        assert!(!st.update.busy);
        assert!(st.update.config.is_none());
        st.apply(&Event::UpdateChanged {
            state: crate::update::UpdateState::Checking,
            busy: true,
            scheduled: true,
        });
        assert_eq!(st.update.state.word(), "checking");
        assert!(st.update.busy && st.update.scheduled);
        st.apply(&Event::UpdateChanged {
            state: crate::update::UpdateState::UpToDate,
            busy: false,
            scheduled: true,
        });
        assert_eq!(st.update.state.word(), "upToDate");
        assert!(!st.update.busy && st.update.scheduled);
    }

    #[test]
    fn zoom_events_change_the_tab_and_the_site_and_a_closed_tab_forgets_its_level() {
        let mut st = BrowserState::default();
        open(&mut st, 1, Life::Record);
        st.apply(&Event::TabZoomed {
            id: TabId(1),
            permille: 1210,
        });
        st.apply(&Event::SiteZoomed {
            tab: TabId(1),
            host: "a.example".to_owned(),
            permille: 1210,
            at: Millis(1),
        });
        assert_eq!(st.zoom.of_tab(TabId(1)), 1210);
        assert_eq!(st.zoom.of_site("a.example"), 1210);
        // A level for a tab that is not there is dropped, not kept for a tab that may come.
        st.apply(&Event::TabZoomed {
            id: TabId(9),
            permille: 1500,
        });
        assert_eq!(st.zoom.tab_count(), 1);
        // The site's level outlives the tab; the tab's does not.
        st.apply(&Event::TabClosed(TabId(1)));
        assert_eq!(st.zoom.tab_count(), 0);
        assert_eq!(st.zoom.of_site("a.example"), 1210);
        // Actual size, off the list, and the whole list: each forgets.
        open(&mut st, 2, Life::Record);
        let zoomed = |host: &str, permille: u16| Event::SiteZoomed {
            tab: TabId(2),
            host: host.to_owned(),
            permille,
            at: Millis(2),
        };
        st.apply(&zoomed("a.example", 1000));
        assert_eq!(st.zoom.site_count(), 0);
        for host in ["a.example", "b.example", "c.example"] {
            st.apply(&zoomed(host, 1100));
        }
        st.apply(&Event::SiteZoomForgotten {
            host: "b.example".to_owned(),
        });
        assert_eq!(st.zoom.of_site("b.example"), 1000);
        assert_eq!(st.zoom.site_count(), 2);
        st.apply(&Event::SiteZoomsCleared);
        assert_eq!(st.zoom.site_count(), 0);
    }

    #[test]
    fn a_fresh_state_has_one_personal_space_one_personal_profile_and_nothing_parked() {
        for st in [
            BrowserState::default(),
            BrowserState::with_settings(Settings::default()),
        ] {
            assert_eq!(st.spaces, crate::Spaces::default());
            assert_eq!(st.spaces.current(), emblem_primitives::SpaceId::FIRST);
            assert_eq!(st.profiles, crate::Profiles::default());
            assert!(st.profiles.current().is_personal());
            assert!(st.parked.is_empty());
            assert!(st.strip.tabs.is_empty());
        }
    }

    #[test]
    fn a_rename_lands_on_the_tab_in_the_current_or_a_parked_strip() {
        use emblem_primitives::SpaceId;
        let mut st = BrowserState {
            strip: strip(vec![tab(1, Life::Active, 0)], Some(1)),
            ..BrowserState::default()
        };
        st.parked.insert(
            SpaceId::from_raw(2),
            strip(vec![tab(3, Life::Sleeping, 0)], Some(3)),
        );
        st.apply(&Event::TabRenamed {
            id: TabId(1),
            name: Some("One".to_owned()),
        });
        st.apply(&Event::TabRenamed {
            id: TabId(3),
            name: Some("Three".to_owned()),
        });
        assert_eq!(st.strip.get(TabId(1)).unwrap().label(), "One");
        assert_eq!(
            st.parked[&SpaceId::from_raw(2)]
                .get(TabId(3))
                .unwrap()
                .name
                .as_deref(),
            Some("Three")
        );
        // `None` gives the title back; a tab that is not there changes nothing.
        st.apply(&Event::TabRenamed {
            id: TabId(1),
            name: None,
        });
        assert_eq!(st.strip.get(TabId(1)).unwrap().name, None);
        let before = st.clone();
        st.apply(&Event::TabRenamed {
            id: TabId(9),
            name: Some("x".to_owned()),
        });
        assert_eq!(st.strip, before.strip);
        assert_eq!(st.parked, before.parked);
    }

    #[test]
    fn a_tab_is_found_in_the_current_strip_first_and_then_in_a_parked_one() {
        use emblem_primitives::SpaceId;
        let mut st = BrowserState {
            strip: strip(
                vec![tab(1, Life::Active, 0), tab(2, Life::Background, 0)],
                Some(1),
            ),
            ..BrowserState::default()
        };
        st.parked.insert(
            SpaceId::from_raw(2),
            strip(vec![tab(3, Life::Sleeping, 0)], Some(3)),
        );
        st.parked.insert(
            SpaceId::from_raw(3),
            strip(vec![tab(4, Life::Record, 0), tab(5, Life::Record, 0)], None),
        );
        // The current strip: tabs 1 and 2.
        assert_eq!(ids(st.strip_holding(TabId(2)).unwrap()), [1, 2]);
        // A parked one: the strip that holds the tab, not the first parked.
        assert_eq!(ids(st.strip_holding(TabId(3)).unwrap()), [3]);
        assert_eq!(ids(st.strip_holding(TabId(5)).unwrap()), [4, 5]);
        // No strip holds a tab that does not exist, or one that was closed.
        assert!(st.strip_holding(TabId(9)).is_none());
        st.apply(&Event::TabClosed(TabId(2)));
        assert!(st.strip_holding(TabId(2)).is_none());
        // The mutable form reaches the same strips: the change lands in the strip that holds it.
        st.strip_holding_mut(TabId(5))
            .and_then(|strip| strip.get_mut(TabId(5)))
            .unwrap()
            .title = "five".to_owned();
        assert_eq!(
            st.parked[&SpaceId::from_raw(3)]
                .get(TabId(5))
                .unwrap()
                .title,
            "five"
        );
        assert_eq!(st.strip.get(TabId(1)).unwrap().title, "");
        st.strip_holding_mut(TabId(1))
            .and_then(|strip| strip.get_mut(TabId(1)))
            .unwrap()
            .title = "one".to_owned();
        assert_eq!(st.strip.get(TabId(1)).unwrap().title, "one");
        assert!(st.strip_holding_mut(TabId(9)).is_none());
    }

    #[test]
    fn the_current_strip_wins_when_a_tab_id_is_in_two_strips() {
        use emblem_primitives::SpaceId;
        // It cannot happen (ids are unique), but the order is the contract: current first.
        let mut st = BrowserState {
            strip: strip(vec![tab(1, Life::Active, 0)], Some(1)),
            ..BrowserState::default()
        };
        st.parked.insert(
            SpaceId::from_raw(2),
            strip(vec![tab(1, Life::Record, 0), tab(7, Life::Record, 0)], None),
        );
        assert_eq!(ids(st.strip_holding(TabId(1)).unwrap()), [1]);
    }

    // ---- spaces (P5): the swap, the list events, the tab that moves ------------------------------

    fn space_of(id: u64, name: &str) -> crate::Space {
        crate::Space {
            id: emblem_primitives::SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: "💼".to_owned(),
            shares_sign_ins: true,
            agent: false,
            accent: 0,
            new_tab: None,
        }
    }

    fn sid(n: u64) -> emblem_primitives::SpaceId {
        emblem_primitives::SpaceId::from_raw(n)
    }

    /// Three spaces, the first current with tabs 1 (a pin, `Background`) and 2 (selected, `Active`).
    /// Space 2 holds tabs 3 (selected, `Background`) and 4 (`Sleeping`); space 3 holds nothing.
    fn three_spaces() -> BrowserState {
        let mut pin = tab(1, Life::Background, 0);
        pin.pinned = true;
        let mut st = BrowserState {
            strip: strip(vec![pin, tab(2, Life::Active, 0)], Some(2)),
            spaces: crate::Spaces::from_parts(
                vec![
                    space_of(1, "Personal"),
                    space_of(2, "Work"),
                    space_of(3, "Play"),
                ],
                sid(1),
            ),
            ..BrowserState::default()
        };
        st.parked.insert(
            sid(2),
            strip(
                vec![tab(3, Life::Background, 0), tab(4, Life::Sleeping, 0)],
                Some(3),
            ),
        );
        st
    }

    fn enter(st: &mut BrowserState, n: u64) {
        st.apply(&Event::SpaceEntered { space: sid(n) });
    }

    #[test]
    fn entering_a_space_swaps_the_strips_and_each_keeps_its_tabs_and_selection() {
        let mut st = three_spaces();
        enter(&mut st, 2);
        assert_eq!(st.spaces.current(), sid(2));
        assert_eq!(ids(&st.strip), [3, 4]);
        assert_eq!(st.strip.selected, Some(TabId(3)));
        assert_eq!(ids(&st.parked[&sid(1)]), [1, 2]);
        assert_eq!(st.parked[&sid(1)].selected, Some(TabId(2)));
        // And back: the first space's tabs, its selection, its pin.
        enter(&mut st, 1);
        assert_eq!(st.spaces.current(), sid(1));
        assert_eq!(ids(&st.strip), [1, 2]);
        assert_eq!(st.strip.selected, Some(TabId(2)));
        assert!(st.strip.get(TabId(1)).unwrap().pinned);
        assert_eq!(ids(&st.parked[&sid(2)]), [3, 4]);
        assert_eq!(st.parked[&sid(2)].selected, Some(TabId(3)));
    }

    #[test]
    fn the_selected_tab_of_the_space_left_goes_to_the_background_and_the_one_entered_comes_up() {
        let mut st = three_spaces();
        assert_eq!(life(&st, 2), Life::Active);
        enter(&mut st, 2);
        assert_eq!(
            st.parked[&sid(1)].get(TabId(2)).unwrap().life,
            Life::Background,
            "the tab left is no longer on screen"
        );
        assert_eq!(
            life(&st, 3),
            Life::Active,
            "the remembered tab is on screen"
        );
        assert_eq!(
            life(&st, 4),
            Life::Sleeping,
            "a tab without a view is the engine's"
        );
    }

    #[test]
    fn entering_a_space_that_has_no_strip_gives_an_empty_one_and_keeps_the_old() {
        let mut st = three_spaces();
        enter(&mut st, 3);
        assert_eq!(st.spaces.current(), sid(3));
        assert!(st.strip.tabs.is_empty());
        assert_eq!(st.strip.selected, None);
        assert_eq!(ids(&st.parked[&sid(1)]), [1, 2]);
        assert_eq!(ids(&st.parked[&sid(2)]), [3, 4]);
        // Leaving an empty space parks nothing.
        enter(&mut st, 1);
        assert!(!st.parked.contains_key(&sid(3)));
    }

    #[test]
    fn entering_the_current_space_or_one_that_is_not_there_changes_nothing() {
        let mut st = three_spaces();
        let before = st.clone();
        enter(&mut st, 1);
        enter(&mut st, 9);
        assert_eq!(st.strip, before.strip);
        assert_eq!(st.parked, before.parked);
        assert_eq!(st.spaces, before.spaces);
    }

    #[test]
    fn the_closed_tabs_of_a_space_wait_for_it() {
        let mut st = three_spaces();
        st.apply(&Event::TabClosed(TabId(1)));
        assert_eq!(st.strip.closed.len(), 1);
        enter(&mut st, 2);
        assert!(
            st.strip.closed.is_empty(),
            "the reopen list is this space's"
        );
        enter(&mut st, 1);
        assert_eq!(st.strip.closed.len(), 1);
    }

    #[test]
    fn a_space_is_added_renamed_given_an_icon_and_moved() {
        let mut st = BrowserState::default();
        st.apply(&Event::SpaceAdded {
            space: space_of(2, "Work"),
        });
        st.apply(&Event::SpaceAdded {
            space: space_of(3, "Play"),
        });
        assert_eq!(st.spaces.list().len(), 3);
        assert_eq!(st.spaces.current(), sid(1), "adding does not enter");
        st.apply(&Event::SpaceRenamed {
            space: sid(2),
            name: " Study ".to_owned(),
        });
        st.apply(&Event::SpaceIconSet {
            space: sid(2),
            icon: "🚀".to_owned(),
        });
        let two = st.spaces.get(sid(2)).unwrap();
        assert_eq!((two.name.as_str(), two.icon.as_str()), ("Study", "🚀"));
        st.apply(&Event::SpaceMoved {
            space: sid(3),
            to: 0,
        });
        let order: Vec<u64> = st.spaces.list().iter().map(|s| s.id.get()).collect();
        assert_eq!(order, [3, 1, 2]);
        // An event about a space that is not there changes nothing.
        let before = st.spaces.clone();
        st.apply(&Event::SpaceRenamed {
            space: sid(9),
            name: "x".to_owned(),
        });
        st.apply(&Event::SpaceMoved {
            space: sid(9),
            to: 0,
        });
        assert_eq!(st.spaces, before);
    }

    /// The New Tab sites of a space: the shared ones until it has its own, its own then (an emptied
    /// set too), and the shared ones again only with Spaces off. The rest is shared always.
    #[test]
    fn new_tab_shows_the_spaces_own_sites_or_the_shared_ones() {
        use emblem_blueprint::{NewTabCanvas, NewTabShortcut, NewTabSites};
        let sites = |host: &str| NewTabSites {
            pinned_shortcuts: vec![NewTabShortcut {
                label: host.to_owned(),
                url: format!("https://{host}/"),
            }],
            hidden_hosts: BTreeSet::from([format!("not-{host}")]),
        };
        let mut st = three_spaces();
        st.settings.flags.spaces = true;
        st.settings.new_tab.canvas = NewTabCanvas::Dots;
        st.settings.new_tab = st
            .settings
            .new_tab
            .clone()
            .with_sites(sites("shared.example"));
        let set = |st: &mut BrowserState, id: u64, sites: NewTabSites| {
            st.apply(&Event::SpaceNewTabSet {
                space: sid(id),
                sites,
            });
        };
        enter(&mut st, 2);
        assert_eq!(*st.new_tab(), st.settings.new_tab, "none of its own");
        set(&mut st, 2, sites("two.example"));
        assert_eq!(st.new_tab().sites(), sites("two.example"));
        assert_eq!(st.new_tab().canvas, NewTabCanvas::Dots);
        // Another space still shows the shared ones, and its own when it has them.
        enter(&mut st, 3);
        assert_eq!(st.new_tab().sites(), sites("shared.example"));
        set(&mut st, 3, NewTabSites::default());
        assert_eq!(
            st.new_tab().sites(),
            NewTabSites::default(),
            "an emptied set stays empty"
        );
        // Off: one set, the shared one, and nothing of the spaces' is lost.
        st.settings.flags.spaces = false;
        assert_eq!(st.new_tab().sites(), sites("shared.example"));
        st.settings.flags.spaces = true;
        assert_eq!(st.new_tab().sites(), NewTabSites::default());
        // A deleted space's set goes with it.
        enter(&mut st, 1);
        st.apply(&Event::SpaceRemoved { space: sid(2) });
        assert!(st.spaces.list().iter().all(|s| s.id != sid(2)));
        assert_eq!(st.new_tab().sites(), sites("shared.example"));
    }

    fn accent_of(st: &BrowserState, id: u64) -> Option<u8> {
        st.spaces.get(sid(id)).map(|s| s.accent)
    }

    #[test]
    fn an_accent_is_set_clamped_to_seven_and_an_unknown_space_is_ignored() {
        let mut st = three_spaces();
        let set = |st: &mut BrowserState, id: u64, accent: u8| {
            st.apply(&Event::SpaceAccentSet {
                space: sid(id),
                accent,
            });
        };
        set(&mut st, 2, 5);
        assert_eq!(accent_of(&st, 2), Some(5));
        assert_eq!(accent_of(&st, 3), Some(0), "only that space");
        set(&mut st, 2, 0);
        assert_eq!(accent_of(&st, 2), Some(0));
        // An event past the last accent is the last accent (a script or an old build may send one).
        set(&mut st, 3, 8);
        assert_eq!(accent_of(&st, 3), Some(7));
        set(&mut st, 3, u8::MAX);
        assert_eq!(accent_of(&st, 3), Some(7));
        // A space that is not there changes nothing, and no space appears.
        let before = st.clone();
        set(&mut st, 9, 4);
        assert_eq!(st.spaces, before.spaces);
        // The tabs, the current space and the strips are not touched by a colour.
        assert_eq!(st.strip, before.strip);
        assert_eq!(st.parked, before.parked);
        assert_eq!(st.spaces.current(), sid(1));
    }

    #[test]
    fn the_next_accent_follows_the_adds_the_deletes_and_the_colours_the_person_set() {
        let mut st = BrowserState::default();
        let add = |st: &mut BrowserState, id: u64| {
            let accent = st.spaces.next_accent();
            let mut space = space_of(id, "S");
            space.accent = accent;
            st.apply(&Event::SpaceAdded { space });
        };
        assert_eq!(st.spaces.next_accent(), 1, "home has 0");
        add(&mut st, 2);
        add(&mut st, 3);
        add(&mut st, 4);
        assert_eq!(
            [accent_of(&st, 2), accent_of(&st, 3), accent_of(&st, 4)],
            [Some(1), Some(2), Some(3)]
        );
        // The middle one is deleted: its colour is free again and the next space takes it.
        st.apply(&Event::SpaceRemoved { space: sid(3) });
        assert_eq!(st.spaces.next_accent(), 2);
        add(&mut st, 5);
        assert_eq!(accent_of(&st, 5), Some(2));
        // A colour the person picked counts as used.
        st.apply(&Event::SpaceAccentSet {
            space: sid(5),
            accent: 4,
        });
        assert_eq!(st.spaces.next_accent(), 2, "2 is free again");
        add(&mut st, 6);
        assert_eq!(accent_of(&st, 6), Some(2));
        assert_eq!(st.spaces.next_accent(), 5);
        // Eight spaces use the eight colours: the first again when every colour is used.
        for id in 7..=8 {
            add(&mut st, id);
        }
        assert_eq!(st.spaces.list().len(), 7);
        assert_eq!(st.spaces.next_accent(), 7);
        add(&mut st, 9);
        assert_eq!(st.spaces.list().len(), 8);
        assert_eq!(st.spaces.next_accent(), 0, "all eight are taken");
    }

    #[test]
    fn removing_a_space_drops_its_parked_strip_and_what_the_state_kept_for_its_tabs() {
        let mut st = three_spaces();
        st.apply(&Event::TabZoomed {
            id: TabId(3),
            permille: 1210,
        });
        assert_eq!(
            st.zoom.tab_count(),
            1,
            "a parked tab's zoom is kept like any tab's"
        );
        st.apply(&Event::SpaceRemoved { space: sid(2) });
        assert!(st.spaces.get(sid(2)).is_none());
        assert!(!st.parked.contains_key(&sid(2)));
        assert!(st.strip_holding(TabId(3)).is_none());
        assert_eq!(ids(&st.strip), [1, 2], "the current strip is untouched");
        assert_eq!(
            st.zoom.tab_count(),
            0,
            "what the state kept for its tabs goes with them"
        );
    }

    #[test]
    fn the_first_space_cannot_be_removed() {
        let mut st = three_spaces();
        enter(&mut st, 2);
        let before = st.clone();
        st.apply(&Event::SpaceRemoved {
            space: emblem_primitives::SpaceId::FIRST,
        });
        assert_eq!(st.spaces, before.spaces);
        assert_eq!(st.parked, before.parked);
        assert_eq!(st.strip, before.strip);
    }

    #[test]
    fn removing_the_current_space_leaves_the_first_one_current_and_loses_no_other_tab() {
        let mut st = three_spaces();
        enter(&mut st, 2);
        st.apply(&Event::SpaceRemoved { space: sid(2) });
        assert_eq!(
            st.spaces.current(),
            sid(1),
            "never a current space that is not there"
        );
        assert_eq!(ids(&st.strip), [1, 2]);
        assert!(
            st.parked.is_empty(),
            "the removed space's strip is gone with it"
        );
        assert!(st.spaces.get(sid(2)).is_none());
        assert!(st.strip_holding(TabId(3)).is_none());
    }

    #[test]
    fn a_tab_moves_to_another_space_without_going_there() {
        let mut st = three_spaces();
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(2),
            space: sid(2),
        });
        assert_eq!(st.spaces.current(), sid(1), "moving does not switch");
        assert_eq!(ids(&st.strip), [1]);
        assert_eq!(
            st.strip.selected,
            Some(TabId(1)),
            "the neighbour is selected here"
        );
        assert_eq!(ids(&st.parked[&sid(2)]), [3, 4, 2], "appended");
        assert_eq!(
            st.parked[&sid(2)].selected,
            Some(TabId(3)),
            "their selection is theirs"
        );
        assert_eq!(
            st.parked[&sid(2)].get(TabId(2)).unwrap().life,
            Life::Background,
            "a tab in another space is not the one on screen"
        );
    }

    /// Space 2 parked with tab 3 remembered and tabs 4 (a view) and 5 (asleep) beside it.
    fn parked_with_a_neighbour() -> BrowserState {
        let mut st = three_spaces();
        st.parked.insert(
            sid(2),
            strip(
                vec![
                    tab(3, Life::Background, 0),
                    tab(4, Life::Background, 0),
                    tab(5, Life::Sleeping, 0),
                ],
                Some(3),
            ),
        );
        st
    }

    /// The life of tab `n` in whichever space it is.
    fn life_anywhere(st: &BrowserState, n: u64) -> Life {
        st.tabs_everywhere()
            .find(|t| t.id == TabId(n))
            .map(|t| t.life)
            .unwrap()
    }

    fn actives(st: &BrowserState) -> Vec<u64> {
        st.tabs_everywhere()
            .filter(|t| t.life == Life::Active)
            .map(|t| t.id.0)
            .collect()
    }

    #[test]
    fn closing_the_remembered_tab_of_a_parked_strip_does_not_put_its_neighbour_on_screen() {
        let mut st = parked_with_a_neighbour();
        assert_eq!(
            actives(&st),
            [2],
            "the tab on screen is the only Active one"
        );
        st.apply(&Event::TabClosed(TabId(3)));
        assert_eq!(ids(&st.parked[&sid(2)]), [4, 5]);
        assert_eq!(
            st.parked[&sid(2)].selected,
            Some(TabId(4)),
            "the neighbour is the remembered one now"
        );
        assert_eq!(
            life_anywhere(&st, 4),
            Life::Background,
            "but it is not on screen"
        );
        assert_eq!(actives(&st), [2]);

        // Closing a tab that is not the remembered one changes no life.
        st.apply(&Event::TabClosed(TabId(5)));
        assert_eq!(actives(&st), [2]);
        // On the strip that is on screen the neighbour does come up.
        st.apply(&Event::TabClosed(TabId(2)));
        assert_eq!(st.strip.selected, Some(TabId(1)));
        assert_eq!(life(&st, 1), Life::Active);
        assert_eq!(actives(&st), [1]);
    }

    #[test]
    fn moving_the_remembered_tab_out_of_a_parked_strip_does_not_put_its_neighbour_on_screen() {
        let mut st = parked_with_a_neighbour();
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(3),
            space: sid(3),
        });
        assert_eq!(ids(&st.parked[&sid(2)]), [4, 5]);
        assert_eq!(st.parked[&sid(2)].selected, Some(TabId(4)));
        assert_eq!(life_anywhere(&st, 4), Life::Background);
        assert_eq!(
            life_anywhere(&st, 3),
            Life::Background,
            "and the tab that moved"
        );
        assert_eq!(actives(&st), [2]);
    }

    #[test]
    fn a_pin_that_moves_is_still_a_pin_and_lands_at_the_end_of_the_pins() {
        let mut st = three_spaces();
        let mut other = tab(5, Life::Record, 0);
        other.pinned = true;
        st.parked.get_mut(&sid(2)).unwrap().tabs.insert(0, other);
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(1),
            space: sid(2),
        });
        let dest = &st.parked[&sid(2)];
        assert_eq!(ids(dest), [5, 1, 3, 4]);
        assert!(dest.get(TabId(1)).unwrap().pinned);
        assert!(dest.tabs[..2].iter().all(|t| t.pinned));
        assert!(dest.tabs[2..].iter().all(|t| !t.pinned));
    }

    #[test]
    fn a_tab_moves_to_a_space_that_had_no_strip_and_a_private_tab_never_moves() {
        let mut st = three_spaces();
        let mut private = tab(6, Life::Background, 0);
        private.private = true;
        st.apply(&Event::TabOpened(private));
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(6),
            space: sid(3),
        });
        assert_eq!(
            ids(&st.strip),
            [1, 2, 6],
            "a private tab belongs to no space"
        );
        assert!(!st.parked.contains_key(&sid(3)));
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(2),
            space: sid(3),
        });
        assert_eq!(ids(&st.parked[&sid(3)]), [2]);
        // Into the space it is in, to a space that is not there, a tab that is not there: nothing.
        let before = st.clone();
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(1),
            space: sid(1),
        });
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(1),
            space: sid(9),
        });
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(99),
            space: sid(3),
        });
        assert_eq!(st.strip, before.strip);
        assert_eq!(st.parked, before.parked);
    }

    #[test]
    fn a_tab_of_a_parked_space_can_move_to_the_current_one() {
        let mut st = three_spaces();
        st.apply(&Event::TabMovedToSpace {
            tab: TabId(4),
            space: sid(1),
        });
        assert_eq!(ids(&st.strip), [1, 2, 4]);
        assert_eq!(ids(&st.parked[&sid(2)]), [3]);
    }

    #[test]
    fn a_parked_tabs_title_loading_audio_crash_and_load_events_reach_that_tab() {
        let mut st = three_spaces();
        // Tab 3 is in the parked space 2; a tab with the same events in the current strip is 2.
        st.apply(&Event::TabTitle {
            id: TabId(3),
            title: "Parked".to_owned(),
        });
        st.apply(&Event::TabLoading {
            id: TabId(3),
            loading: true,
        });
        st.apply(&Event::TabHold {
            id: TabId(3),
            hold: Hold {
                audio: true,
                ..Hold::default()
            },
        });
        st.apply(&Event::TabLoadBegan {
            id: TabId(3),
            at: Millis(5),
        });
        st.apply(&Event::PipChanged {
            tab: TabId(3),
            active: true,
        });
        let parked = st.parked[&sid(2)].get(TabId(3)).unwrap();
        assert_eq!(parked.title, "Parked");
        assert!(parked.loading, "it has a view, so it loads");
        assert!(parked.hold.audio);
        assert_eq!(parked.load_began, Some(Millis(5)));
        assert!(parked.pip);
        // The current space's tabs were not the ones that changed.
        assert_eq!(st.strip.get(TabId(2)).unwrap().title, "");
        assert!(!st.strip.get(TabId(2)).unwrap().loading);
        assert!(!st.strip.get(TabId(2)).unwrap().hold.audio);
        // A crash, and a sleep: the life of the parked tab changes, the current selection does not.
        st.apply(&Event::TabLife {
            id: TabId(3),
            life: Life::Crashed {
                auto_reloaded: false,
            },
            surface: None,
        });
        st.apply(&Event::TabCrashReloaded(TabId(4)));
        assert_eq!(
            st.parked[&sid(2)].get(TabId(3)).unwrap().life,
            Life::Crashed {
                auto_reloaded: false
            }
        );
        assert!(
            !st.parked[&sid(2)].get(TabId(3)).unwrap().loading,
            "no view, no load"
        );
        assert!(st.parked[&sid(2)].get(TabId(4)).unwrap().reload_spent);
        assert_eq!(st.strip.selected, Some(TabId(2)));
        assert_eq!(life(&st, 2), Life::Active);
    }

    #[test]
    fn a_new_view_for_a_parked_tab_is_a_background_view_whatever_the_event_says() {
        let mut st = three_spaces();
        st.apply(&Event::TabLife {
            id: TabId(4),
            life: Life::Active,
            surface: Some(SurfaceId(40)),
        });
        let t = st.parked[&sid(2)].get(TabId(4)).unwrap();
        assert_eq!(
            t.life,
            Life::Background,
            "only the strip on screen has an Active tab"
        );
        assert_eq!(t.surface, Some(SurfaceId(40)));
    }

    #[test]
    fn a_parked_tab_is_closed_into_its_own_strips_reopen_list() {
        let mut st = three_spaces();
        st.apply(&Event::TabClosed(TabId(4)));
        assert_eq!(ids(&st.parked[&sid(2)]), [3]);
        assert_eq!(st.parked[&sid(2)].closed.len(), 1);
        assert!(
            st.strip.closed.is_empty(),
            "the current space's list is its own"
        );
        assert!(st.strip_holding(TabId(4)).is_none());
    }

    #[test]
    fn clearing_the_history_empties_every_spaces_reopen_list() {
        let mut st = three_spaces();
        st.apply(&Event::TabClosed(TabId(4)));
        st.apply(&Event::TabClosed(TabId(1)));
        assert_eq!(st.parked[&sid(2)].closed.len(), 1);
        assert_eq!(st.strip.closed.len(), 1);
        st.apply(&Event::HistoryCleared {
            since: Millis(0),
            at: Millis(10),
        });
        assert!(st.strip.closed.is_empty());
        assert!(
            st.parked[&sid(2)].closed.is_empty(),
            "addresses of pages visited go with a clear"
        );
    }

    #[test]
    fn the_whole_state_finds_a_tab_in_any_strip_and_in_any_closed_list() {
        let mut st = three_spaces();
        st.apply(&Event::TabClosed(TabId(4)));
        assert_eq!(st.find_tab(TabId(3)).unwrap().id, TabId(3));
        assert_eq!(
            st.find_tab(TabId(4)).unwrap().id,
            TabId(4),
            "closed, in a parked strip"
        );
        assert!(st.find_tab(TabId(99)).is_none());
        assert_eq!(st.space_holding(TabId(2)), Some(sid(1)));
        assert_eq!(st.space_holding(TabId(3)), Some(sid(2)));
        assert_eq!(
            st.space_holding(TabId(4)),
            None,
            "a closed tab is in no space"
        );
        let all: Vec<u64> = st.tabs_everywhere().map(|t| t.id.0).collect();
        assert_eq!(all, [1, 2, 3]);
    }
}
