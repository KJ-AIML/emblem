//! What joins the engine to the machine: the wall clock, the `Host` (the profile writer and the
//! replies), the `WebEngine` the engine talks to (WebKit, with the timers and the field focus
//! taken out), and the profile as it is loaded before the window opens.
//!
//! Nothing here touches GPUI: `app` turns what `AppWeb` collected into GPUI timers and focus.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use emblem_blueprint::Settings;
use emblem_domain::reader::Budget;
use emblem_domain::shield::Rule;
use emblem_domain::{BookmarkTree, DownloadEntry, ExternalUrl, History, IconKey, Png, SessionDoc};
use emblem_engine::{
    Capabilities, Effect, EngineError, Host, Outcome, Stopwatch, WebEngine, WebError,
};
use emblem_primitives::{Clock, DownloadId, Millis, ReplyId, SiteUrl, SurfaceId, TabId, World};
use emblem_store::{
    BookmarksLoad, BookmarksOutcome, CurtainLoad, Persisted, Record, Store, StoreError, Writer,
    WriterHandle,
};
use emblem_web_wk::WkEngine;
use serde_json::Value;

use crate::replies::{Replies, Sink};

/// The file in the profile folder that names the process holding the profile (its pid, in
/// decimal). Written once the store's lock is ours, removed on a clean quit; a second launch on
/// the same world reads it to bring the first one to the front.
pub const PID_FILE: &str = "emblem.pid";

/// The longest a record waits in the writer, and the least time between two writes (ADR-001 F5:
/// one session write per second at most).
pub const WRITE_DEBOUNCE: Duration = Duration::from_secs(1);

/// One line on stderr. A failed write is ignored: there is nowhere else to report it.
pub fn log(message: &str) {
    let _ignored = writeln!(std::io::stderr(), "emblem: {message}");
}

/// The trampoline sink (`fn(&str)`, as `trampoline::set_sink` and `wk::set_sink` take).
pub fn log_panic(message: &str) {
    log(message);
}

// ---- the clock ------------------------------------------------------------------------------

/// The system's wall clock, in milliseconds since the Unix epoch. It can go backwards (see
/// `Millis`); a clock set before 1970 reads 0. The engine's layers below cannot read time, so
/// this lives in the app.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Millis {
        let since = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default();
        Millis(u64::try_from(since.as_millis()).unwrap_or(u64::MAX))
    }
}

/// The stopwatch of the engine (`Engine::with_stopwatch`): budgets on the monotonic clock. The
/// layers below read no clock, so what a page decides the size of (reading mode's extraction, 250
/// ms) is bounded by this one, which does not go backwards when the person sets the date.
#[derive(Debug, Clone, Copy, Default)]
pub struct InstantStopwatch;

/// A budget that is spent at `deadline`.
struct InstantBudget {
    deadline: Instant,
}

impl Budget for InstantBudget {
    fn spent(&self) -> bool {
        Instant::now() >= self.deadline
    }
}

impl Stopwatch for InstantStopwatch {
    fn start(&self, limit_ms: u64) -> Box<dyn Budget> {
        Box::new(InstantBudget {
            deadline: Instant::now()
                .checked_add(Duration::from_millis(limit_ms))
                .unwrap_or_else(Instant::now),
        })
    }
}

// ---- the host -------------------------------------------------------------------------------

/// A kind of record (the session, the settings and the bookmarks as whole documents, the Curtain's
/// rows as a set) that a failed read makes read-only for the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum RecordKind {
    Session,
    Settings,
    Bookmarks,
    /// What the person hid on sites (`Record::CurtainHost`, one row per host): written per row, but
    /// a failed read of the table means the rows on disk were not seen, and a row written from the
    /// empty list the run started with would replace a host's real one (I2).
    Curtain,
}

impl RecordKind {
    /// The kind of `record`, if it is one a failed read makes read-only (the history, icon and
    /// download records are not).
    pub fn of(record: &Record) -> Option<RecordKind> {
        match record {
            Record::Session(_) => Some(RecordKind::Session),
            Record::Settings(_) => Some(RecordKind::Settings),
            Record::Bookmarks(_) => Some(RecordKind::Bookmarks),
            Record::CurtainHost { .. } => Some(RecordKind::Curtain),
            Record::Visit { .. }
            | Record::VisitRemoved { .. }
            | Record::HistoryCleared { .. }
            | Record::Icon { .. }
            | Record::Download { .. } => None,
            // S1 (spaces) and S3 (profiles) decide whether a failed read of these makes them
            // read-only; until a load exists there is nothing to protect.
            Record::Spaces(_) | Record::Profiles(_) => None,
        }
    }

    fn name(self) -> &'static str {
        match self {
            RecordKind::Session => "session",
            RecordKind::Settings => "settings",
            RecordKind::Bookmarks => "bookmarks",
            RecordKind::Curtain => "curtain",
        }
    }
}

/// The app side of the engine: records go to the profile writer, replies wait for whoever asked
/// (`replies::Replies`: the window takes its own out by id, `take_reply`; the script socket's router
/// claims the ids of the requests it parks and has them delivered straight to it, `claim_outcome`).
///
/// A kind in `read_only` (its load at launch failed with a store error, so what is on disk was
/// not read and may well be good) is never written this run: each such record is dropped, and
/// the first one of each kind is logged and, unless the launch notice already said so for that kind
/// (`announce`), signalled (`take_withheld`: the browser says so in the notice bar, once per kind
/// per run). Without this, the blank tab the app opens in place of an
/// unreadable session would overwrite the stored session within a second (I2).
pub struct AppHost {
    writer: Option<WriterHandle>,
    read_only: BTreeSet<RecordKind>,
    /// The read-only kinds whose first dropped record was logged.
    told: BTreeSet<RecordKind>,
    /// The kinds that were told for the first time since `take_withheld`: the signal the browser
    /// turns into a notice.
    withheld: Vec<RecordKind>,
    /// Every kind a record was dropped for since `take_dropped`.
    dropped: BTreeSet<RecordKind>,
    /// The kinds the launch notice already said are not saved (`announce`): not signalled.
    announced: BTreeSet<RecordKind>,
    /// The answers that landed and who waits for them (see `replies`).
    pub(crate) replies: Replies,
    pid_file: Option<PathBuf>,
}

impl AppHost {
    pub fn new(
        writer: WriterHandle,
        pid_file: Option<PathBuf>,
        read_only: BTreeSet<RecordKind>,
    ) -> AppHost {
        AppHost {
            writer: Some(writer),
            read_only,
            told: BTreeSet::new(),
            withheld: Vec::new(),
            dropped: BTreeSet::new(),
            announced: BTreeSet::new(),
            replies: Replies::default(),
            pid_file,
        }
    }

    /// From now on the answers of the ids the script router claims (`claim_outcome`) go to `sink`.
    pub fn deliver_claimed_replies(&mut self, sink: Sink) {
        self.replies.set_sink(sink);
    }

    /// The outcome of a script command, with a `Pending` id claimed for the router, or turned into
    /// its answer when that has landed already (`Replies::claim_outcome`).
    pub fn claim_outcome(
        &mut self,
        outcome: Result<Outcome<Value>, EngineError>,
    ) -> Result<Outcome<Value>, EngineError> {
        self.replies.claim_outcome(outcome)
    }

    /// The kinds whose first record was dropped since the last call (`persist`), taken out. Each
    /// kind comes once per run: the app turns them into a notice, so the person hears that what
    /// they change is not being saved (`notice::withheld`).
    pub fn take_withheld(&mut self) -> Vec<RecordKind> {
        std::mem::take(&mut self.withheld)
    }

    /// Counts `kinds` as told: the launch notice already said their changes are not saved, so a
    /// dropped record of one is no news (`take_withheld` never gives it). Call it before the first
    /// command runs.
    pub fn announce(&mut self, kinds: &BTreeSet<RecordKind>) {
        self.announced.extend(kinds.iter().copied());
    }

    /// Every kind a record was dropped for since the last call, in order, taken out. Unlike
    /// `take_withheld` it names a kind each time one is dropped again: the browser reads it after
    /// a command the window ran, so a "Bookmarked" is not said over a write that was lost.
    pub fn take_dropped(&mut self) -> Vec<RecordKind> {
        std::mem::take(&mut self.dropped).into_iter().collect()
    }

    /// The window's reply for `id`, taken out (an id the router claimed never waits here).
    pub fn take_reply(&mut self, id: ReplyId) -> Option<Result<Value, EngineError>> {
        self.replies.take(id)
    }

    /// Removes the pid file, then writes what is pending and stops the writer, which frees the
    /// profile's lock. The pid file goes first: once the lock is free another Emblem may take
    /// the world and write its own, which ours must not remove. Records that come after are
    /// dropped. Safe to call twice.
    pub fn shutdown(&mut self) {
        if let Some(file) = self.pid_file.take()
            && let Err(e) = std::fs::remove_file(&file)
        {
            log(&format!("{}: {e}", file.display()));
        }
        if let Some(writer) = self.writer.take()
            && let Err(e) = writer.shutdown()
        {
            log(&format!("the profile writer failed: {e}"));
        }
    }
}

impl Host for AppHost {
    fn persist(&mut self, p: Persisted<Record>) {
        if let Some(kind) = RecordKind::of(p.get())
            && self.read_only.contains(&kind)
        {
            self.dropped.insert(kind);
            if self.told.insert(kind) {
                if !self.announced.contains(&kind) {
                    self.withheld.push(kind);
                }
                log(&format!(
                    "{0}: not saved this run (the stored {0} could not be read at launch and is \
                     kept as it was)",
                    kind.name()
                ));
            }
            return;
        }
        if let Some(writer) = &self.writer {
            writer.submit(p);
        }
    }

    fn reply(&mut self, id: ReplyId, v: Result<Value, EngineError>) {
        self.replies.land(id, v);
    }
}

// ---- the web engine -------------------------------------------------------------------------

/// One `Effect::FetchIcon`: the site, the URL, and every URL the page declared (R2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IconFetch {
    pub key: IconKey,
    pub url: SiteUrl,
    pub declared: Vec<SiteUrl>,
}

/// One update step the engine asked the app for (`Effect::UpdateFetchFeed`, `Effect::UpdateStage`):
/// the network bridge runs it on `emblem-net`'s pool (R2) and answers with a `WebEvent`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateRequest {
    /// Fetch the feed and its signature.
    Feed {
        reply: ReplyId,
        url: SiteUrl,
        sig_url: SiteUrl,
    },
    /// Download, verify and stage the archive of the offer; `auto`: nobody clicked.
    Stage {
        reply: ReplyId,
        offer: Box<emblem_domain::update::Offer>,
        auto: bool,
    },
}

/// What the app owes the engine after a call: the timers to start, whether the field asked
/// for the keyboard, the icons to fetch, the links to hand to other apps, and (test worlds) a
/// window size.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Owed {
    pub timers: Vec<(u64, ReplyId)>,
    pub focus_field: bool,
    /// Test worlds: the window content size `window.resizeForTest` asked for, in points.
    pub resize: Option<(u32, u32)>,
    /// For the network bridge (`net::NetBridge`), never fetched here.
    pub fetches: Vec<IconFetch>,
    /// `Effect::OpenExternal`: links for other apps, and whether the person said **Open**
    /// (`emblem_sys_mac::app::open_external`).
    pub externals: Vec<(ExternalUrl, bool)>,
    /// `Effect::RevealInFinder`: files to show in the Finder (`emblem_sys_mac::reveal_in_finder`).
    pub reveals: Vec<PathBuf>,
    /// `Effect::CopyText`: text for the clipboard, in order (the last one wins).
    pub copies: Vec<emblem_engine::ClipText>,
    /// `Effect::UpdateFetchFeed` and `Effect::UpdateStage`: for the network bridge.
    pub updates: Vec<UpdateRequest>,
}

/// The `WebEngine` the engine runs: `Effect::Timer`, `Effect::FocusField`, `Effect::FetchIcon`,
/// `Effect::OpenExternal`, `Effect::RevealInFinder`, `Effect::CopyText`, `Effect::UpdateFetchFeed` and
/// `Effect::UpdateStage` are the app's (they are kept for `app` to act on once `execute` returns), every other effect
/// goes to the page side, `P` (WebKit in the app).
pub struct AppWeb<P> {
    pub page: P,
    owed: Owed,
}

impl<P: WebEngine> AppWeb<P> {
    pub fn new(page: P) -> AppWeb<P> {
        AppWeb {
            page,
            owed: Owed::default(),
        }
    }

    /// What the last calls left for the app, taken out.
    pub fn take_owed(&mut self) -> Owed {
        std::mem::take(&mut self.owed)
    }
}

impl<P: WebEngine> WebEngine for AppWeb<P> {
    fn capabilities(&self) -> Capabilities {
        self.page.capabilities()
    }

    fn pip_active(&self, tab: TabId) -> Option<bool> {
        self.page.pip_active(tab)
    }

    fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
        match e {
            Effect::Timer { after_ms, reply } => {
                self.owed.timers.push((*after_ms, *reply));
                Ok(None)
            }
            Effect::FocusField => {
                self.owed.focus_field = true;
                Ok(None)
            }
            Effect::ResizeWindowForTest { width, height } => {
                self.owed.resize = Some((*width, *height));
                Ok(None)
            }
            Effect::FetchIcon { key, url, declared } => {
                self.owed.fetches.push(IconFetch {
                    key: key.clone(),
                    url: url.clone(),
                    declared: declared.clone(),
                });
                Ok(None)
            }
            Effect::OpenExternal { url, confirmed } => {
                self.owed.externals.push((url.clone(), *confirmed));
                Ok(None)
            }
            Effect::RevealInFinder { path } => {
                self.owed.reveals.push(PathBuf::from(path));
                Ok(None)
            }
            Effect::CopyText { text } => {
                self.owed.copies.push(text.clone());
                Ok(None)
            }
            Effect::UpdateFetchFeed {
                reply,
                url,
                sig_url,
            } => {
                self.owed.updates.push(UpdateRequest::Feed {
                    reply: *reply,
                    url: url.clone(),
                    sig_url: sig_url.clone(),
                });
                Ok(None)
            }
            Effect::UpdateStage { reply, offer, auto } => {
                self.owed.updates.push(UpdateRequest::Stage {
                    reply: *reply,
                    offer: offer.clone(),
                    auto: *auto,
                });
                Ok(None)
            }
            // The app owns the stores and the profile folders; the page side has nothing to do
            // (S3 implements them here).
            Effect::SwitchProfile { .. } | Effect::DeleteProfile { .. } => Ok(None),
            other => self.page.apply(other),
        }
    }
}

/// The web engine of the app.
pub type Web = AppWeb<WkEngine>;

// ---- the profile, before the window ----------------------------------------------------------

/// The profile as it was on disk at launch.
pub struct Profile {
    pub dir: PathBuf,
    /// Our pid file, when it could be written.
    pub pid_file: Option<PathBuf>,
    pub store: Store,
    pub settings: Settings,
    pub session: Option<SessionDoc>,
    pub history: History,
    /// The site icons (`Store::load_icons`).
    pub icons: BTreeMap<IconKey, Png>,
    /// The sites of `icons`, the least recently used first (the order the store ranked them in): the
    /// state starts its icon recency from it (`icons::IconRecency::seeded`).
    pub icon_order: Vec<IconKey>,
    /// The downloads list (`Store::load_downloads`).
    pub downloads: BTreeMap<DownloadId, DownloadEntry>,
    /// The bookmarks (`Store::load_bookmarks_report`).
    pub bookmarks: BookmarkTree,
    /// What reading the bookmarks took: clean, mended (a copy of the original kept), or set aside.
    pub bookmarks_outcome: BookmarksOutcome,
    /// What the person hid on sites (`Store::load_curtain`), and how many rows were mended or set
    /// aside.
    pub curtain: CurtainLoad,
    /// The kinds whose load failed (a store error, not a record set aside): `AppHost` writes
    /// none of them this run.
    pub read_only: BTreeSet<RecordKind>,
}

/// What `open_profile` reads from the store (the `Store` itself; a test gives one that fails).
pub trait ProfileReads {
    fn load_settings(&self, clock: &dyn Clock) -> Result<Settings, StoreError>;
    fn load_session(&self, clock: &dyn Clock) -> Result<Option<SessionDoc>, StoreError>;
    fn load_history(&self, clock: &dyn Clock) -> Result<History, StoreError>;
    /// The site icons, the most recently used first (`Store::load_icons_ranked`).
    fn load_icons(
        &self,
        clock: &dyn Clock,
        history: &History,
    ) -> Result<Vec<(IconKey, Png)>, StoreError>;
    fn load_downloads(
        &self,
        clock: &dyn Clock,
    ) -> Result<BTreeMap<DownloadId, DownloadEntry>, StoreError>;
    fn load_bookmarks(&self, clock: &dyn Clock) -> Result<BookmarksLoad, StoreError>;
    fn load_curtain(&self, clock: &dyn Clock) -> Result<CurtainLoad, StoreError>;
}

impl ProfileReads for Store {
    fn load_settings(&self, clock: &dyn Clock) -> Result<Settings, StoreError> {
        Store::load_settings(self, clock)
    }
    fn load_session(&self, clock: &dyn Clock) -> Result<Option<SessionDoc>, StoreError> {
        Store::load_session(self, clock)
    }
    fn load_history(&self, clock: &dyn Clock) -> Result<History, StoreError> {
        Store::load_history(self, clock)
    }
    fn load_icons(
        &self,
        clock: &dyn Clock,
        history: &History,
    ) -> Result<Vec<(IconKey, Png)>, StoreError> {
        Store::load_icons_ranked(self, clock, history)
    }
    fn load_downloads(
        &self,
        clock: &dyn Clock,
    ) -> Result<BTreeMap<DownloadId, DownloadEntry>, StoreError> {
        Store::load_downloads(self, clock)
    }
    fn load_bookmarks(&self, clock: &dyn Clock) -> Result<BookmarksLoad, StoreError> {
        Store::load_bookmarks_report(self, clock)
    }
    fn load_curtain(&self, clock: &dyn Clock) -> Result<CurtainLoad, StoreError> {
        Store::load_curtain(self, clock)
    }
}

/// The settings, session, history, icons, downloads and bookmarks of a profile, and which of them
/// must not be written.
#[derive(Debug)]
pub struct Loaded {
    pub settings: Settings,
    pub session: Option<SessionDoc>,
    pub history: History,
    pub icons: BTreeMap<IconKey, Png>,
    /// The sites of `icons`, the least recently used first (`Profile::icon_order`).
    pub icon_order: Vec<IconKey>,
    pub downloads: BTreeMap<DownloadId, DownloadEntry>,
    pub bookmarks: BookmarkTree,
    pub bookmarks_outcome: BookmarksOutcome,
    pub curtain: CurtainLoad,
    pub read_only: BTreeSet<RecordKind>,
}

/// Loads the parts. A part that cannot be read is logged and starts empty (or at its defaults). A
/// record the store could read but not parse was set aside by the store and comes back `Ok`
/// (empty), so its kind stays writable; a store *error* (`Err`) means what is on disk was not read
/// at all, so the session, the settings or the bookmarks become read-only for the run (I2): the
/// empty tree the app starts with must never overwrite the person's bookmarks.
/// History, icons and downloads are written per row, never as a whole document, so they stay
/// writable. The Curtain's rows are written per row too, but a store *error* reading the table means
/// the hidden items on disk were not seen: it is read-only as well (a new rule for a host would
/// replace that host's real row with a list that is missing what was there).
pub fn load_parts(store: &impl ProfileReads, clock: &dyn Clock) -> Loaded {
    let mut read_only = BTreeSet::new();
    let settings = store.load_settings(clock).unwrap_or_else(|e| {
        log(&format!("settings: {e}; using the defaults"));
        read_only.insert(RecordKind::Settings);
        Settings::default()
    });
    let session = store.load_session(clock).unwrap_or_else(|e| {
        log(&format!("session: {e}; starting with one blank tab"));
        read_only.insert(RecordKind::Session);
        None
    });
    let history = store.load_history(clock).unwrap_or_else(|e| {
        log(&format!("history: {e}; starting empty"));
        History::default()
    });
    let ranked = store.load_icons(clock, &history).unwrap_or_else(|e| {
        log(&format!("icons: {e}; starting without"));
        Vec::new()
    });
    // Most recent first from the store; the state wants the least recent first.
    let icon_order: Vec<IconKey> = ranked.iter().rev().map(|(key, _)| key.clone()).collect();
    let icons: BTreeMap<IconKey, Png> = ranked.into_iter().collect();
    let downloads = store.load_downloads(clock).unwrap_or_else(|e| {
        log(&format!("downloads: {e}; starting with an empty list"));
        BTreeMap::new()
    });
    let BookmarksLoad {
        tree: bookmarks,
        outcome: bookmarks_outcome,
    } = store.load_bookmarks(clock).unwrap_or_else(|e| {
        log(&format!("bookmarks: {e}; starting with none"));
        read_only.insert(RecordKind::Bookmarks);
        BookmarksLoad {
            tree: BookmarkTree::new(),
            outcome: BookmarksOutcome::Clean,
        }
    });
    let curtain = store.load_curtain(clock).unwrap_or_else(|e| {
        log(&format!("hidden items: {e}; starting with none"));
        read_only.insert(RecordKind::Curtain);
        CurtainLoad::default()
    });
    Loaded {
        settings,
        session,
        history,
        icons,
        icon_order,
        downloads,
        bookmarks,
        bookmarks_outcome,
        curtain,
        read_only,
    }
}

/// Why the profile could not be opened.
#[derive(Debug)]
pub enum OpenError {
    /// Another Emblem has this world's profile (in this folder) open.
    Locked(PathBuf),
    /// Anything else (the folder, the file).
    Failed(String),
}

/// The home folder (`$HOME`).
pub fn home() -> Result<PathBuf, OpenError> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| OpenError::Failed("HOME is not set".to_owned()))
}

/// Opens the world's profile under `home` and loads it (`load_parts`: a part that cannot be read
/// is logged and starts empty, and a session or settings the store failed to read is never
/// overwritten this run).
pub fn open_profile(home: &Path, world: &World, clock: &dyn Clock) -> Result<Profile, OpenError> {
    let dir = emblem_store::profile_dir(home, world);
    std::fs::create_dir_all(&dir)
        .map_err(|e| OpenError::Failed(format!("{}: {e}", dir.display())))?;
    let store = match Store::open(&dir) {
        Ok(store) => store,
        Err(StoreError::Locked) => return Err(OpenError::Locked(dir)),
        Err(e) => return Err(OpenError::Failed(format!("{}: {e}", dir.display()))),
    };
    let pid_file = write_pid_file(&dir, std::process::id())
        .map_err(|e| log(&format!("{PID_FILE}: {e}")))
        .ok();
    let Loaded {
        settings,
        session,
        history,
        icons,
        icon_order,
        downloads,
        bookmarks,
        bookmarks_outcome,
        curtain,
        read_only,
    } = load_parts(&store, clock);
    Ok(Profile {
        dir,
        pid_file,
        store,
        settings,
        session,
        history,
        icons,
        icon_order,
        downloads,
        bookmarks,
        bookmarks_outcome,
        curtain,
        read_only,
    })
}

/// Writes `pid` to the pid file in `dir` (replacing a stale one) and returns its path.
pub fn write_pid_file(dir: &Path, pid: u32) -> std::io::Result<PathBuf> {
    let file = dir.join(PID_FILE);
    std::fs::write(&file, format!("{pid}\n"))?;
    Ok(file)
}

/// The pid the pid file in `dir` names, if it is there and reads as one.
pub fn read_pid_file(dir: &Path) -> Option<i32> {
    let text = std::fs::read_to_string(dir.join(PID_FILE)).ok()?;
    text.trim().parse::<i32>().ok().filter(|pid| *pid > 0)
}

/// The environment variable a test world reads extra Shield domains from (comma-separated):
/// `cargo xtask bench demo-local` blocks its fixture ad host with it. Only a test world reads it
/// (R9), and the engine ignores the rules outside a test world too.
pub const TEST_SHIELD_EXTRA: &str = "EMBLEM_TEST_SHIELD_EXTRA";

/// The block rules in `value` (`ads.localhost,tracker.test`): one per comma-separated domain that
/// the list format reads (`shield::parse`); the others are logged and dropped.
pub fn test_shield_extra(value: &str) -> Vec<Rule> {
    value
        .split(',')
        .map(str::trim)
        .filter(|d| !d.is_empty())
        .filter_map(|d| match emblem_domain::shield::parse(d) {
            Ok(rules) if rules.len() == 1 && matches!(rules[..], [Rule::Block { .. }]) => {
                rules.into_iter().next()
            }
            _ => {
                log(&format!(
                    "{TEST_SHIELD_EXTRA}: `{d}` is not a domain; skipped"
                ));
                None
            }
        })
        .collect()
}

/// The params of `session.restore`: the stored session, or one with no tabs.
pub fn restore_params(session: Option<&SessionDoc>) -> Value {
    let doc = session
        .and_then(|doc| serde_json::to_value(doc).ok())
        .unwrap_or_else(|| serde_json::json!({ "version": 1, "tabs": [] }));
    serde_json::json!({ "doc": doc })
}

/// Where downloads go (R9): `~/Downloads` in the real world; a test world's own
/// `<profile>/Downloads`, so a test run never writes into the person's folder.
pub fn downloads_dir(home: &Path, world: &World, profile_dir: &Path) -> PathBuf {
    if world.is_test() {
        profile_dir.join("Downloads")
    } else {
        home.join("Downloads")
    }
}

/// Starts the writer over the profile's store.
pub fn spawn_writer(store: Store) -> WriterHandle {
    Writer::spawn(store, WRITE_DEBOUNCE)
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_stopwatch_hands_out_budgets_on_the_monotonic_clock() {
        use emblem_engine::Stopwatch as _;
        let watch = super::InstantStopwatch;
        // Spent at once for no time, never for ten minutes, and spent for good once it is.
        let none = watch.start(0);
        assert!(none.spent() && none.spent());
        let long = watch.start(600_000);
        assert!(!long.spent());
        // A budget is spent by waiting, not by asking.
        let short = watch.start(30);
        std::thread::sleep(std::time::Duration::from_millis(60));
        assert!(short.spent());
        // A limit that overflows the clock is no limit that panics.
        let _ = watch.start(u64::MAX);
    }
    use super::*;
    use emblem_primitives::TabId;

    #[test]
    fn test_worlds_download_into_their_profile() {
        let home = Path::new("/Users/me");
        let profile = Path::new("/Users/me/Library/Application Support/Emblem (t1)");
        let t1 = World::parse("t1").unwrap();
        assert_eq!(downloads_dir(home, &t1, profile), profile.join("Downloads"));
        assert_eq!(
            downloads_dir(home, &World::Real, profile),
            home.join("Downloads")
        );
    }

    #[test]
    fn app_web_keeps_reveals() {
        let mut web = AppWeb::new(Page(Vec::new()));
        let reveal = Effect::RevealInFinder {
            path: "/d/x.bin".to_owned(),
        };
        assert_eq!(web.apply(&reveal), Ok(None));
        assert!(web.page.0.is_empty());
        assert_eq!(web.take_owed().reveals, [PathBuf::from("/d/x.bin")]);
    }

    #[test]
    fn app_web_keeps_the_profile_effects_and_gives_the_page_the_store_one() {
        // The app owns the stores and the profile folders: a switch or a delete never reaches the
        // page side (S3 implements them here). Erasing a WebKit store is the page side's (S2).
        let mut web = AppWeb::new(Page(Vec::new()));
        let profile = emblem_primitives::ProfileId::personal();
        let switch = Effect::SwitchProfile {
            profile: profile.clone(),
        };
        let delete = Effect::DeleteProfile { profile };
        assert_eq!(web.apply(&switch), Ok(None));
        assert_eq!(web.apply(&delete), Ok(None));
        assert!(web.page.0.is_empty(), "{:?}", web.page.0);
        let erase = Effect::EraseStore {
            key: emblem_primitives::StoreKey::World,
        };
        assert_eq!(web.apply(&erase), Ok(Some(SurfaceId(7))));
        assert_eq!(web.page.0, vec![erase]);
    }

    #[test]
    fn system_clock_reads_the_wall_clock() {
        let before = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();
        let now = SystemClock.now().0;
        let after = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_millis();
        assert!(u128::from(now) >= before && u128::from(now) <= after);
        // After 2020-01-01 and before 2100-01-01: milliseconds, not seconds or microseconds.
        assert!(now > 1_577_836_800_000 && now < 4_102_444_800_000, "{now}");
    }

    struct Page(Vec<Effect>);
    impl WebEngine for Page {
        fn capabilities(&self) -> Capabilities {
            Capabilities {
                content_rules: true,
                ..Capabilities::default()
            }
        }
        /// Tab 5 floats, tab 6 does not, any other tab it cannot say.
        fn pip_active(&self, tab: TabId) -> Option<bool> {
            match tab.0 {
                5 => Some(true),
                6 => Some(false),
                _ => None,
            }
        }
        fn apply(&mut self, e: &Effect) -> Result<Option<SurfaceId>, WebError> {
            self.0.push(e.clone());
            Ok(Some(SurfaceId(7)))
        }
    }

    #[test]
    fn app_web_asks_the_page_side_what_floats() {
        // The engine asks the web engine through the app's wrapper before the sleeper runs: the
        // answer is the page side's (WebKit's native view), unchanged, `None` included.
        let web = AppWeb::new(Page(Vec::new()));
        assert_eq!(web.pip_active(TabId(5)), Some(true));
        assert_eq!(web.pip_active(TabId(6)), Some(false));
        assert_eq!(web.pip_active(TabId(7)), None);
    }

    #[test]
    fn app_web_keeps_timers_and_focus_and_passes_the_rest() {
        let mut web = AppWeb::new(Page(Vec::new()));
        assert!(web.capabilities().content_rules);
        let timer = Effect::Timer {
            after_ms: 250,
            reply: ReplyId(3),
        };
        assert_eq!(web.apply(&timer), Ok(None));
        assert_eq!(web.apply(&Effect::FocusField), Ok(None));
        let resize = Effect::ResizeWindowForTest {
            width: 900,
            height: 600,
        };
        assert_eq!(web.apply(&resize), Ok(None));
        let page = SiteUrl::parse("https://a.test/favicon.ico").unwrap();
        let fetch = Effect::FetchIcon {
            key: IconKey::of(&page).unwrap(),
            url: page.clone(),
            declared: vec![page.clone()],
        };
        assert_eq!(web.apply(&fetch), Ok(None));
        let mail = emblem_domain::ExternalUrl::parse("mailto:a@b.test").unwrap();
        let open = Effect::OpenExternal {
            url: mail.clone(),
            confirmed: false,
        };
        assert_eq!(web.apply(&open), Ok(None));
        let copy = Effect::CopyText {
            text: "https://a.test/".into(),
        };
        assert_eq!(web.apply(&copy), Ok(None));
        let reload = Effect::Reload { tab: TabId(1) };
        assert_eq!(web.apply(&reload), Ok(Some(SurfaceId(7))));
        // The page side never sees a fetch (R2: only the bridge's NetWorker does), nor a copy.
        assert_eq!(web.page.0, vec![reload]);
        assert_eq!(
            web.take_owed(),
            Owed {
                timers: vec![(250, ReplyId(3))],
                focus_field: true,
                resize: Some((900, 600)),
                fetches: vec![IconFetch {
                    key: IconKey::of(&page).unwrap(),
                    url: page.clone(),
                    declared: vec![page],
                }],
                externals: vec![(mail, false)],
                reveals: vec![],
                copies: vec![emblem_engine::ClipText::from("https://a.test/")],
                updates: vec![],
            }
        );
        assert_eq!(web.take_owed(), Owed::default());
    }

    #[test]
    fn app_web_keeps_update_requests_for_the_network_bridge_and_never_passes_them_on() {
        // R2: the page side never sees an update fetch; only the bridge's NetWorker does.
        let mut web = AppWeb::new(Page(Vec::new()));
        let feed = SiteUrl::parse("https://updates.emblem.test/appcast.json").unwrap();
        let sig = SiteUrl::parse("https://updates.emblem.test/appcast.json.minisig").unwrap();
        let ask = Effect::UpdateFetchFeed {
            reply: ReplyId(4),
            url: feed.clone(),
            sig_url: sig.clone(),
        };
        assert_eq!(web.apply(&ask), Ok(None));
        assert!(web.page.0.is_empty());
        assert_eq!(
            web.take_owed().updates,
            vec![UpdateRequest::Feed {
                reply: ReplyId(4),
                url: feed,
                sig_url: sig
            }]
        );
    }

    /// Whole-branch review WA-9: a profile starts its icon recency from the order the store ranked the
    /// icons in (the later of a row's time and the last visit to its site), least recent first, so
    /// the first evictions of the run drop the least recently used and not the smallest keys.
    #[test]
    fn a_loaded_profile_starts_its_icon_recency_from_the_stores_ranking() {
        use emblem_domain::icons::IconRecency;
        use emblem_domain::{BrowserState, Event, Tab};
        let dir = tempfile::tempdir().unwrap();
        let png = emblem_testkit::png_1x1().unwrap();
        let site = |name: &str| {
            IconKey::of(&SiteUrl::parse(&format!("https://{name}.test/")).unwrap()).unwrap()
        };
        {
            // Written the way the engine writes: apply, then the record, through the writer.
            let writer = spawn_writer(Store::open(dir.path()).unwrap());
            let mut state = BrowserState::default();
            let mut tab = Tab::new(TabId(1), Millis(0));
            tab.url = Some(SiteUrl::parse("https://start.test/").unwrap());
            let mut emit = |event: Event| {
                state.apply(&event);
                if let Some(record) = emblem_store::Persisted::from_event(&event, &state) {
                    writer.submit(record);
                }
            };
            emit(Event::TabOpened(tab));
            // Stored at 10, 20, 30: `a` is the smallest key and the oldest, `c` the newest.
            for (name, at) in [("a", 10), ("b", 20), ("c", 30)] {
                emit(Event::IconStored {
                    tab: TabId(1),
                    key: site(name),
                    png: png.clone(),
                    at: Millis(at),
                });
            }
            // `a` was visited after all of them: the visit counts as use, so `a` is the newest.
            emit(Event::Visited {
                tab: TabId(1),
                url: SiteUrl::parse("https://a.test/page").unwrap(),
                title: String::new(),
                at: Millis(100),
            });
            writer.shutdown().unwrap();
        }
        let store = Store::open(dir.path()).unwrap();
        let loaded = load_parts(&store, &emblem_testkit::FakeClock::new(0));
        let order: Vec<&str> = loaded.icon_order.iter().map(IconKey::as_str).collect();
        assert_eq!(
            order,
            [
                "https://b.test:443",
                "https://c.test:443",
                "https://a.test:443"
            ],
            "least recent first"
        );
        assert_eq!(loaded.icons.len(), 3);
        // What the app does with it: the numbers follow the order.
        let recency = IconRecency::seeded(&loaded.icon_order);
        let (b, c, a) = (
            recency.of(&site("b")),
            recency.of(&site("c")),
            recency.of(&site("a")),
        );
        assert!(0 < b && b < c && c < a, "{b} {c} {a}");
        // A profile that could not read its icons starts with none, and no order.
        assert_eq!(IconRecency::seeded(&[]).of(&site("a")), 0);
    }

    #[test]
    fn the_pid_file_is_written_and_read_back() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_pid_file(dir.path()), None);
        let file = write_pid_file(dir.path(), 4242).unwrap();
        assert_eq!(file, dir.path().join(PID_FILE));
        assert_eq!(read_pid_file(dir.path()), Some(4242));
        // A stale file is replaced.
        write_pid_file(dir.path(), 77).unwrap();
        assert_eq!(read_pid_file(dir.path()), Some(77));
        // Not a pid: none.
        std::fs::write(&file, "garbage").unwrap();
        assert_eq!(read_pid_file(dir.path()), None);
        std::fs::write(&file, "0").unwrap();
        assert_eq!(read_pid_file(dir.path()), None);
    }

    #[test]
    fn the_host_hands_its_replies_to_the_ring_and_removes_its_pid_file() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let pid_file = write_pid_file(dir.path(), 1).unwrap();
        let mut host = AppHost::new(spawn_writer(store), Some(pid_file.clone()), BTreeSet::new());
        for i in 0..300_u64 {
            host.reply(ReplyId(i), Ok(Value::Null));
        }
        assert_eq!(host.replies.unclaimed(), crate::replies::MAX_REPLIES);
        // Taken out by id, once; an evicted one is gone.
        assert_eq!(host.take_reply(ReplyId(299)), Some(Ok(Value::Null)));
        assert_eq!(host.take_reply(ReplyId(299)), None);
        assert_eq!(host.take_reply(ReplyId(0)), None);
        // A claimed id goes to the router's sink, not the ring.
        let (tx, mut rx) = futures::channel::mpsc::unbounded();
        host.deliver_claimed_replies(tx);
        let claimed = host.claim_outcome(Ok(Outcome::Pending(ReplyId(1000))));
        assert!(matches!(claimed, Ok(Outcome::Pending(ReplyId(1000)))));
        host.reply(ReplyId(1000), Ok(Value::Bool(true)));
        assert_eq!(
            rx.try_recv().ok(),
            Some((ReplyId(1000), Ok(Value::Bool(true))))
        );
        assert_eq!(host.take_reply(ReplyId(1000)), None);
        host.shutdown();
        assert!(!pid_file.exists());
        host.shutdown();
    }

    /// The session and settings reads fail as a disk error would; the history reads through.
    struct FailingReads<'a>(&'a Store);

    impl ProfileReads for FailingReads<'_> {
        fn load_settings(&self, _: &dyn Clock) -> Result<Settings, StoreError> {
            Err(StoreError::Io("injected read failure".to_owned()))
        }
        fn load_session(&self, _: &dyn Clock) -> Result<Option<SessionDoc>, StoreError> {
            Err(StoreError::Io("injected read failure".to_owned()))
        }
        fn load_history(&self, clock: &dyn Clock) -> Result<History, StoreError> {
            self.0.load_history(clock)
        }
        fn load_icons(
            &self,
            clock: &dyn Clock,
            history: &History,
        ) -> Result<Vec<(IconKey, Png)>, StoreError> {
            self.0.load_icons_ranked(clock, history)
        }
        fn load_downloads(
            &self,
            clock: &dyn Clock,
        ) -> Result<BTreeMap<DownloadId, DownloadEntry>, StoreError> {
            self.0.load_downloads(clock)
        }
        fn load_bookmarks(&self, clock: &dyn Clock) -> Result<BookmarksLoad, StoreError> {
            self.0.load_bookmarks_report(clock)
        }
        fn load_curtain(&self, clock: &dyn Clock) -> Result<CurtainLoad, StoreError> {
            self.0.load_curtain(clock)
        }
    }

    /// One launch of the app over the profile in `dir`, as `main` wires it (the engine with the
    /// real registry and a fake web engine): the profile is loaded (through `FailingReads` when
    /// `fail`), `session.restore` gets what was loaded, a tab at `open` is opened, the tabs position is
    /// toggled `toggles` times; then the writer is flushed and stopped. What was loaded comes back.
    fn launch(dir: &Path, fail: bool, open: &str, toggles: usize) -> (Loaded, AppHost) {
        use emblem_domain::BrowserState;
        use emblem_engine::{Call, Engine, Registry, cmds};
        use emblem_testkit::{FakeClock, FakeWeb};
        use std::sync::Arc;

        let clock = Arc::new(FakeClock::new(0));
        let store = Store::open(dir).unwrap();
        let loaded = if fail {
            load_parts(&FailingReads(&store), clock.as_ref())
        } else {
            load_parts(&store, clock.as_ref())
        };
        let mut host = AppHost::new(spawn_writer(store), None, loaded.read_only.clone());
        let state = BrowserState {
            settings: loaded.settings.clone(),
            history: loaded.history.clone(),
            icons: loaded.icons.clone(),
            icon_recency: emblem_domain::icons::IconRecency::seeded(&loaded.icon_order),
            icons_persisted: loaded.icons.keys().cloned().collect(),
            ..BrowserState::default()
        };
        let mut engine = Engine::new(Registry::build(cmds::all()).unwrap(), state, clock);
        let mut web = FakeWeb::new();
        let params = restore_params(loaded.session.as_ref());
        engine
            .execute(
                "session.restore",
                params,
                Call::internal(),
                &mut web,
                &mut host,
            )
            .unwrap();
        let open = serde_json::json!({ "url": open });
        engine
            .execute("tab.new", open, Call::ui(), &mut web, &mut host)
            .unwrap();
        for _ in 0..toggles {
            engine
                .execute(
                    "window.toggleTabsPosition",
                    serde_json::json!({}),
                    Call::ui(),
                    &mut web,
                    &mut host,
                )
                .unwrap();
        }
        host.shutdown();
        (loaded, host)
    }

    /// I2: a session or settings the store failed to read is not overwritten by the blank tab
    /// and the default settings the app starts with instead.
    #[test]
    fn a_failed_read_leaves_the_stored_session_and_settings_alone() {
        let dir = tempfile::tempdir().unwrap();
        let clock = emblem_testkit::FakeClock::new(0);
        // A first run stores a session (a blank tab and one opened) and settings (tabs on the
        // left).
        let (first, _) = launch(dir.path(), false, "https://first.example/", 1);
        assert!(first.read_only.is_empty());
        let (stored_session, stored_settings) = {
            let store = Store::open(dir.path()).unwrap();
            (
                store.load_session(&clock).unwrap().unwrap(),
                store.load_settings(&clock).unwrap(),
            )
        };
        assert_eq!(stored_session.tabs.len(), 2);
        assert_ne!(stored_settings, Settings::default());

        // The next run cannot read them: it starts blank, at the defaults, opens a tab and
        // toggles the tabs position twice (back to the default, which differs from the stored).
        let (second, host) = launch(dir.path(), true, "https://second.example/", 2);
        assert_eq!(
            second.read_only,
            BTreeSet::from([RecordKind::Session, RecordKind::Settings])
        );
        assert_eq!(second.session, None);
        assert_eq!(second.settings, Settings::default());

        let store = Store::open(dir.path()).unwrap();
        assert_eq!(store.load_session(&clock).unwrap(), Some(stored_session));
        assert_eq!(store.load_settings(&clock).unwrap(), stored_settings);
        // Both kinds were dropped, and each was told once.
        assert_eq!(host.told, second.read_only);
    }

    /// The bookmarks read fails as a disk error would; everything else reads through.
    struct FailingBookmarks<'a>(&'a Store);

    impl ProfileReads for FailingBookmarks<'_> {
        fn load_settings(&self, clock: &dyn Clock) -> Result<Settings, StoreError> {
            self.0.load_settings(clock)
        }
        fn load_session(&self, clock: &dyn Clock) -> Result<Option<SessionDoc>, StoreError> {
            self.0.load_session(clock)
        }
        fn load_history(&self, clock: &dyn Clock) -> Result<History, StoreError> {
            self.0.load_history(clock)
        }
        fn load_icons(
            &self,
            clock: &dyn Clock,
            history: &History,
        ) -> Result<Vec<(IconKey, Png)>, StoreError> {
            self.0.load_icons_ranked(clock, history)
        }
        fn load_downloads(
            &self,
            clock: &dyn Clock,
        ) -> Result<BTreeMap<DownloadId, DownloadEntry>, StoreError> {
            self.0.load_downloads(clock)
        }
        fn load_bookmarks(&self, _: &dyn Clock) -> Result<BookmarksLoad, StoreError> {
            Err(StoreError::Io("injected read failure".to_owned()))
        }
        fn load_curtain(&self, clock: &dyn Clock) -> Result<CurtainLoad, StoreError> {
            self.0.load_curtain(clock)
        }
    }

    /// One launch as `launch` makes it, for the bookmarks: the profile in `dir` is loaded (the
    /// bookmarks read fails when `fail`), a tab at `page` is opened and bookmarked, and the
    /// writer is flushed and stopped.
    fn launch_and_bookmark(dir: &Path, fail: bool, page: &str) -> (Loaded, AppHost) {
        use emblem_domain::BrowserState;
        use emblem_engine::{Call, Engine, Registry, cmds};
        use emblem_testkit::{FakeClock, FakeWeb};
        use std::sync::Arc;

        let clock = Arc::new(FakeClock::new(0));
        let store = Store::open(dir).unwrap();
        let loaded = if fail {
            load_parts(&FailingBookmarks(&store), clock.as_ref())
        } else {
            load_parts(&store, clock.as_ref())
        };
        let mut host = AppHost::new(spawn_writer(store), None, loaded.read_only.clone());
        let state = BrowserState {
            settings: loaded.settings.clone(),
            history: loaded.history.clone(),
            bookmarks: loaded.bookmarks.clone(),
            ..BrowserState::default()
        };
        let mut engine = Engine::new(Registry::build(cmds::all()).unwrap(), state, clock);
        let mut web = FakeWeb::new();
        let open = serde_json::json!({ "url": page });
        engine
            .execute("tab.new", open, Call::ui(), &mut web, &mut host)
            .unwrap();
        engine
            .execute(
                "bookmark.add",
                serde_json::json!({}),
                Call::ui(),
                &mut web,
                &mut host,
            )
            .unwrap();
        host.shutdown();
        (loaded, host)
    }

    /// I2 for the bookmarks: a document the store failed to read is not overwritten by the empty
    /// tree the app starts with instead, whatever the person bookmarks that run.
    #[test]
    fn bookmarks_read_error_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let clock = emblem_testkit::FakeClock::new(0);
        // A first run keeps a bookmark.
        let (first, _) = launch_and_bookmark(dir.path(), false, "https://first.example/");
        assert!(first.read_only.is_empty());
        assert!(first.bookmarks.is_empty());
        let stored = Store::open(dir.path())
            .unwrap()
            .load_bookmarks(&clock)
            .unwrap();
        assert_eq!(stored.links().count(), 1);

        // The next run cannot read them: it starts with none, and the person bookmarks another
        // page. Neither reaches the disk, and the first run's bookmark is still there.
        let (second, host) = launch_and_bookmark(dir.path(), true, "https://second.example/");
        assert_eq!(second.read_only, BTreeSet::from([RecordKind::Bookmarks]));
        // And it is said, not left to be found out: the notice bar tells the person at launch.
        let said = crate::ui::notice::startup(&second.read_only, second.bookmarks_outcome)
            .expect("a read-only run is announced");
        assert_eq!(
            said.text,
            "Your saved bookmarks couldn't be read. Changes this session won't be saved."
        );
        assert!(second.bookmarks.is_empty());
        let after = Store::open(dir.path())
            .unwrap()
            .load_bookmarks(&clock)
            .unwrap();
        assert_eq!(after, stored);
        // It was told once, and nothing else was held back: the session of that run was written.
        assert_eq!(host.told, BTreeSet::from([RecordKind::Bookmarks]));

        // A later run that can read them again keeps working with them.
        let (third, _) = launch_and_bookmark(dir.path(), false, "https://third.example/");
        assert!(third.read_only.is_empty());
        assert_eq!(third.bookmarks, stored);
        let end = Store::open(dir.path())
            .unwrap()
            .load_bookmarks(&clock)
            .unwrap();
        assert_eq!(end.links().count(), 2);
    }

    /// The hidden-items read fails as a disk error would; everything else reads through.
    struct FailingCurtain<'a>(&'a Store);

    impl ProfileReads for FailingCurtain<'_> {
        fn load_settings(&self, clock: &dyn Clock) -> Result<Settings, StoreError> {
            self.0.load_settings(clock)
        }
        fn load_session(&self, clock: &dyn Clock) -> Result<Option<SessionDoc>, StoreError> {
            self.0.load_session(clock)
        }
        fn load_history(&self, clock: &dyn Clock) -> Result<History, StoreError> {
            self.0.load_history(clock)
        }
        fn load_icons(
            &self,
            clock: &dyn Clock,
            history: &History,
        ) -> Result<Vec<(IconKey, Png)>, StoreError> {
            self.0.load_icons_ranked(clock, history)
        }
        fn load_downloads(
            &self,
            clock: &dyn Clock,
        ) -> Result<BTreeMap<DownloadId, DownloadEntry>, StoreError> {
            self.0.load_downloads(clock)
        }
        fn load_bookmarks(&self, clock: &dyn Clock) -> Result<BookmarksLoad, StoreError> {
            self.0.load_bookmarks_report(clock)
        }
        fn load_curtain(&self, _: &dyn Clock) -> Result<CurtainLoad, StoreError> {
            Err(StoreError::Io("injected read failure".to_owned()))
        }
    }

    /// One launch as `main` wires it, for the Curtain: the profile in `dir` is loaded (the hidden
    /// items' read fails when `fail`), `curtain.sync` runs before a tab is opened at `page`, and
    /// `selector` is hidden on it (the bench's `curtain.hideForTest`, which does what the picker's
    /// answer does); then the writer is flushed and stopped. What the web engine was told comes
    /// back with what was loaded.
    fn launch_and_hide(
        dir: &Path,
        fail: bool,
        page: &str,
        selector: &str,
    ) -> (Loaded, AppHost, Vec<Effect>) {
        use emblem_domain::BrowserState;
        use emblem_engine::{Call, Engine, Registry, cmds};
        use emblem_testkit::{FakeClock, FakeWeb};
        use std::sync::Arc;

        let clock = Arc::new(FakeClock::new(0));
        let store = Store::open(dir).unwrap();
        let loaded = if fail {
            load_parts(&FailingCurtain(&store), clock.as_ref())
        } else {
            load_parts(&store, clock.as_ref())
        };
        let mut host = AppHost::new(spawn_writer(store), None, loaded.read_only.clone());
        let state = BrowserState {
            curtain: loaded.curtain.curtain.clone(),
            world_is_test: true,
            ..BrowserState::default()
        };
        let mut engine = Engine::new(Registry::build(cmds::all()).unwrap(), state, clock);
        let mut web = FakeWeb::new();
        // `main.rs`, in its order: what was hidden is told before any page loads.
        engine
            .execute(
                "curtain.sync",
                serde_json::json!({}),
                Call::internal(),
                &mut web,
                &mut host,
            )
            .unwrap();
        let open = serde_json::json!({ "url": page });
        engine
            .execute("tab.new", open, Call::ui(), &mut web, &mut host)
            .unwrap();
        engine
            .execute(
                "curtain.hideForTest",
                serde_json::json!({ "selector": selector, "label": "div" }),
                Call::script(),
                &mut web,
                &mut host,
            )
            .unwrap();
        host.shutdown();
        (loaded, host, web.applied)
    }

    /// What was hidden in one run is hidden in the next, and is told to the web engine before the
    /// first page of that run loads.
    #[test]
    fn what_was_hidden_survives_a_restart_and_reaches_the_web_engine_first() {
        let dir = tempfile::tempdir().unwrap();
        let clock = emblem_testkit::FakeClock::new(0);
        let (first, _, _) = launch_and_hide(dir.path(), false, "https://news.example/a", "#one");
        assert!(first.read_only.is_empty() && first.curtain.curtain.is_empty());
        let stored = Store::open(dir.path())
            .unwrap()
            .load_curtain(&clock)
            .unwrap();
        assert_eq!(stored.curtain.rules("news.example").len(), 1);
        assert_eq!((stored.repaired, stored.set_aside), (0, 0));

        let (second, _, effects) =
            launch_and_hide(dir.path(), false, "https://news.example/b", "#two");
        assert_eq!(second.curtain, stored);
        // `curtain.sync` came first: the sheet of the host, before the tab's view was made.
        let sheet = effects
            .iter()
            .position(|e| {
                matches!(e, Effect::SetHidden { tab: None, host, css }
                if host == "news.example" && css == "#one{display:none!important}\n")
            })
            .expect("the stored rule is told to the web engine");
        let view = effects
            .iter()
            .position(|e| matches!(e, Effect::CreateView { .. }))
            .expect("a view");
        assert!(sheet < view, "{effects:?}");
        let end = Store::open(dir.path())
            .unwrap()
            .load_curtain(&clock)
            .unwrap();
        assert_eq!(end.curtain.rules("news.example").len(), 2);
    }

    /// I2 for the hidden items: a table the store failed to read is not overwritten by the empty
    /// list the app starts with instead, whatever the person hides that run.
    #[test]
    fn hidden_items_read_error_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let clock = emblem_testkit::FakeClock::new(0);
        launch_and_hide(dir.path(), false, "https://news.example/a", "#one");
        let stored = Store::open(dir.path())
            .unwrap()
            .load_curtain(&clock)
            .unwrap();
        assert_eq!(stored.curtain.rules("news.example").len(), 1);

        // The next run cannot read them: it starts with none, and the person hides another thing
        // on the same site. Neither reaches the disk, and the first run's row is as it was.
        let (second, host, _) = launch_and_hide(dir.path(), true, "https://news.example/b", "#two");
        assert_eq!(second.read_only, BTreeSet::from([RecordKind::Curtain]));
        assert!(second.curtain.curtain.is_empty());
        let said = crate::ui::notice::startup_with_curtain(
            &second.read_only,
            second.bookmarks_outcome,
            &second.curtain,
        )
        .expect("a read-only run is announced");
        assert_eq!(
            said.text,
            "Your saved hidden items couldn't be read. Changes this session won't be saved."
        );
        let after = Store::open(dir.path())
            .unwrap()
            .load_curtain(&clock)
            .unwrap();
        assert_eq!(after, stored);
        assert_eq!(host.told, BTreeSet::from([RecordKind::Curtain]));

        // A later run that can read them again goes on with them.
        launch_and_hide(dir.path(), false, "https://news.example/c", "#three");
        let end = Store::open(dir.path())
            .unwrap()
            .load_curtain(&clock)
            .unwrap();
        assert_eq!(
            end.curtain
                .rules("news.example")
                .iter()
                .map(|r| r.selector.as_str())
                .collect::<Vec<_>>(),
            ["#one", "#three"]
        );
    }

    /// The record `event` gives for `state`, as the engine hands it to the host: a settings record
    /// holds the state's settings, a session record its strip.
    fn record_of(
        event: &emblem_domain::Event,
        state: &emblem_domain::BrowserState,
    ) -> Persisted<Record> {
        Persisted::from_event(event, state).unwrap()
    }

    /// A settings record with a value that is not the default, so a test can tell it was written.
    fn changed_settings() -> Persisted<Record> {
        let state = emblem_domain::BrowserState {
            settings: Settings {
                tabs_position: emblem_blueprint::TabsPosition::Top,
                ..Settings::default()
            },
            ..emblem_domain::BrowserState::default()
        };
        record_of(
            &emblem_domain::Event::SettingsChanged(state.settings.clone()),
            &state,
        )
    }

    fn bookmarks_record() -> Persisted<Record> {
        let state = emblem_domain::BrowserState::default();
        record_of(
            &emblem_domain::Event::BookmarksChanged(Box::new(BookmarkTree::new())),
            &state,
        )
    }

    fn session_record() -> Persisted<Record> {
        let state = emblem_domain::BrowserState::default();
        let tab = emblem_domain::Tab::new(emblem_primitives::TabId(1), Millis(0));
        record_of(&emblem_domain::Event::TabOpened(tab), &state)
    }

    fn host_over(dir: &Path, read_only: &[RecordKind]) -> AppHost {
        let store = Store::open(dir).unwrap();
        AppHost::new(
            spawn_writer(store),
            None,
            read_only.iter().copied().collect(),
        )
    }

    #[test]
    fn a_withheld_record_is_signalled_once_per_kind() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = host_over(dir.path(), &[RecordKind::Settings, RecordKind::Bookmarks]);
        // Nothing was dropped yet: nothing to tell.
        assert!(host.take_withheld().is_empty());

        host.persist(changed_settings());
        // The first dropped record of a kind is signalled; more of the same kind are not.
        assert_eq!(host.take_withheld(), [RecordKind::Settings]);
        host.persist(changed_settings());
        host.persist(changed_settings());
        assert!(
            host.take_withheld().is_empty(),
            "a kind is told once per run"
        );
        // Another kind is told when its first record is dropped.
        host.persist(bookmarks_record());
        host.persist(changed_settings());
        assert_eq!(host.take_withheld(), [RecordKind::Bookmarks]);
        assert!(host.take_withheld().is_empty(), "taking empties the signal");
        host.shutdown();
    }

    #[test]
    fn two_kinds_dropped_between_two_looks_come_in_the_order_they_were_first_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = host_over(
            dir.path(),
            &[
                RecordKind::Session,
                RecordKind::Settings,
                RecordKind::Bookmarks,
            ],
        );
        host.persist(bookmarks_record());
        host.persist(changed_settings());
        host.persist(bookmarks_record());
        host.persist(session_record());
        assert_eq!(
            host.take_withheld(),
            [
                RecordKind::Bookmarks,
                RecordKind::Settings,
                RecordKind::Session
            ]
        );
        assert!(host.take_withheld().is_empty());
        host.shutdown();
    }

    #[test]
    fn a_kind_that_can_be_written_gives_no_signal() {
        let dir = tempfile::tempdir().unwrap();
        // Only the bookmarks are read-only: the settings are written, and say nothing.
        let mut host = host_over(dir.path(), &[RecordKind::Bookmarks]);
        host.persist(changed_settings());
        assert!(host.take_withheld().is_empty());
        assert!(host.take_dropped().is_empty());
        assert!(host.told.is_empty());
        host.shutdown();
        // The write really happened: the value that is not the default reads back.
        let store = Store::open(dir.path()).unwrap();
        let clock = emblem_testkit::FakeClock::new(0);
        let read = store.load_settings(&clock).unwrap();
        assert_ne!(read, Settings::default());
        assert_eq!(read.tabs_position, emblem_blueprint::TabsPosition::Top);
    }

    #[test]
    fn an_announced_kind_is_dropped_and_logged_but_not_signalled() {
        let dir = tempfile::tempdir().unwrap();
        let mut host = host_over(dir.path(), &[RecordKind::Session, RecordKind::Bookmarks]);
        host.announce(&BTreeSet::from([RecordKind::Session]));
        host.persist(session_record());
        host.persist(bookmarks_record());
        // The launch notice said the tabs are not saved: no news. The bookmarks were not said.
        assert_eq!(host.take_withheld(), [RecordKind::Bookmarks]);
        // Both were dropped, and both are on record for the call that dropped them.
        assert_eq!(
            host.take_dropped(),
            [RecordKind::Session, RecordKind::Bookmarks]
        );
        assert!(host.take_dropped().is_empty(), "taking empties it");
        assert_eq!(
            host.told,
            BTreeSet::from([RecordKind::Session, RecordKind::Bookmarks]),
            "the first drop of each kind is still logged"
        );
        // A kind is named by `take_dropped` each time it is dropped again.
        host.persist(session_record());
        host.persist(session_record());
        assert_eq!(host.take_dropped(), [RecordKind::Session]);
        assert!(host.take_withheld().is_empty());
        host.shutdown();
    }

    #[test]
    fn session_read_only_at_launch_keeps_the_launch_notice() {
        use crate::ui::notice::{self, Board, Down};
        use emblem_domain::BrowserState;
        use emblem_engine::{Call, Engine, Registry, cmds};
        use emblem_testkit::{FakeClock, FakeWeb};
        use std::sync::Arc;

        let dir = tempfile::tempdir().unwrap();
        let clock = Arc::new(FakeClock::new(0));
        // A first run leaves a session and settings behind; the second cannot read them.
        launch(dir.path(), false, "https://first.example/", 1);
        let store = Store::open(dir.path()).unwrap();
        let loaded = load_parts(&FailingReads(&store), clock.as_ref());
        assert_eq!(
            loaded.read_only,
            BTreeSet::from([RecordKind::Session, RecordKind::Settings])
        );

        // `main.rs`, in its order: the launch notice goes up, the host is told what it said, and
        // then the first commands run.
        let launch_notice = notice::startup(&loaded.read_only, loaded.bookmarks_outcome).unwrap();
        let mut host = AppHost::new(spawn_writer(store), None, loaded.read_only.clone());
        host.announce(&notice::announced(&loaded.read_only));
        let mut board = Board::default();
        let launch_serial = board.show(launch_notice.clone());

        let state = BrowserState {
            settings: loaded.settings.clone(),
            ..BrowserState::default()
        };
        let mut engine = Engine::new(Registry::build(cmds::all()).unwrap(), state, clock);
        let mut web = FakeWeb::new();
        // What `Browser::settle` does with the host after every call.
        let settle = |host: &mut AppHost, board: &mut Board| {
            let went_up = board.after_call(&host.take_withheld());
            host.take_dropped();
            went_up
        };
        let mut run = |id: &str, params: serde_json::Value, call: Call, host: &mut AppHost| {
            engine.execute(id, params, call, &mut web, host).unwrap();
            settle(host, &mut board)
        };
        let none = serde_json::json!({});
        assert_eq!(
            run("shield.install", none.clone(), Call::internal(), &mut host),
            None
        );
        // `session.restore` opens the restored tabs: each is a session record, dropped.
        let restore = restore_params(loaded.session.as_ref());
        assert_eq!(
            run("session.restore", restore, Call::internal(), &mut host),
            None
        );
        // And the person's first actions: a tab, and a settings change, both dropped too.
        let open = serde_json::json!({ "url": "https://second.example/" });
        assert_eq!(run("tab.new", open, Call::ui(), &mut host), None);
        assert_eq!(
            run("window.toggleTabsPosition", none, Call::ui(), &mut host),
            None
        );

        // The records were dropped, the launch notice is what is on screen, and nothing waits.
        assert!(!host.told.is_empty());
        assert_eq!(board.showing(), Some(&launch_notice));
        assert!(board.waiting().is_none());
        assert_eq!(board.serial(), launch_serial, "no notice went up after it");
        assert!(
            launch_notice
                .text
                .contains("Changes this session won't be saved")
        );

        // A kind the launch notice did NOT cover still produces a notice. With the launch notice
        // showing it waits (it never replaces it) ...
        let dir2 = tempfile::tempdir().unwrap();
        let mut partial = host_over(dir2.path(), &[RecordKind::Session, RecordKind::Bookmarks]);
        partial.announce(&BTreeSet::from([RecordKind::Session]));
        partial.persist(session_record());
        partial.persist(bookmarks_record());
        assert_eq!(board.after_call(&partial.take_withheld()), None);
        assert_eq!(board.showing(), Some(&launch_notice));
        assert_eq!(
            board.waiting().map(|n| n.text.as_str()),
            Some("Changes to your bookmarks aren't being saved this session.")
        );
        // ... and goes up when the launch notice is down.
        assert_eq!(board.take_down(Some(launch_serial)), Down::Next);
        assert_eq!(
            board.showing().map(|n| n.text.as_str()),
            Some("Changes to your bookmarks aren't being saved this session.")
        );
        assert!(board.waiting().is_none());
        // With a free bar it goes up at once.
        let mut free = Board::default();
        partial.persist(bookmarks_record());
        let served = free.after_call(&[RecordKind::Bookmarks]);
        assert_eq!(served, Some(free.serial()));
        partial.shutdown();
        host.shutdown();
    }

    #[test]
    fn only_a_store_error_makes_a_kind_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let clock = emblem_testkit::FakeClock::new(0);
        // An empty (or set-aside) record is `Ok`: writable.
        assert!(load_parts(&store, &clock).read_only.is_empty());
        assert_eq!(
            RecordKind::of(&Record::Settings(Settings::default())),
            Some(RecordKind::Settings)
        );
        assert_eq!(
            RecordKind::of(&Record::Bookmarks(BookmarkTree::new())),
            Some(RecordKind::Bookmarks)
        );
    }

    #[test]
    fn test_shield_extra_keeps_the_domains_only() {
        let rules = test_shield_extra(" ads.localhost, ,##.ad, localhost,Tracker.Test ");
        assert_eq!(
            rules,
            [
                Rule::Block {
                    domain: "ads.localhost".to_owned()
                },
                Rule::Block {
                    domain: "tracker.test".to_owned()
                }
            ]
        );
        assert!(test_shield_extra("").is_empty());
    }

    #[test]
    fn no_session_restores_an_empty_document() {
        assert_eq!(
            restore_params(None),
            serde_json::json!({ "doc": { "version": 1, "tabs": [] } })
        );
        let doc = SessionDoc {
            version: 1,
            tabs: Vec::new(),
            selected: None,
            ..SessionDoc::default()
        };
        assert_eq!(restore_params(Some(&doc))["doc"]["version"], 1);
    }
}
