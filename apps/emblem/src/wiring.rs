//! What joins the engine to the machine: the wall clock, the `Host` (the profile writer and the
//! replies), the `WebEngine` the engine talks to (WebKit, with the timers and the field focus
//! taken out), and the profile as it is loaded before the window opens.
//!
//! Nothing here touches GPUI: `app` turns what `AppWeb` collected into GPUI timers and focus.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use emblem_blueprint::Settings;
use emblem_domain::reader::Budget;
use emblem_domain::shield::Rule;
use emblem_domain::{
    BookmarkTree, BrowserState, DownloadEntry, Event, ExternalUrl, History, IconKey, Png,
    ProfileParts, Profiles, SessionDoc, Spaces, Zoom, home_spaces,
};
use emblem_engine::{
    Call, Capabilities, Effect, Engine, EngineError, Host, Outcome, Stopwatch, WebEngine, WebError,
};
use emblem_primitives::{
    Clock, DownloadId, Millis, ProfileId, ReplyId, SiteUrl, StoreKey, SurfaceId, TabId, World,
};
use emblem_store::{
    BookmarksLoad, BookmarksOutcome, CurtainLoad, Persisted, Record, Store, StoreError, Writer,
    WriterHandle,
};
use serde_json::Value;

use crate::platform::PageEngine;
use crate::replies::Replies;
use crate::replies::Sink;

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
    /// The profile's spaces (`Record::Spaces`, a whole document in the profile's own file): a failed
    /// read means the list on disk was not seen, and a default list written from it would replace
    /// the person's spaces.
    Spaces,
    /// The list of profiles (`Record::Profiles`, a whole document in the world's file): a failed read
    /// would let the one-profile default replace the real list and leave the other profiles' files
    /// with no way in.
    Profiles,
    /// The vault's Never sites (`Record::VaultNever`, a whole list in the world's file, P4): a failed
    /// read would let the empty list replace the person's.
    VaultNever,
}

impl RecordKind {
    /// The kind of `record`, if it is one a failed read makes read-only (the history, icon,
    /// download and zoom records are not).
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
            | Record::Download { .. }
            | Record::SiteZoom { .. }
            | Record::SiteZoomsCleared => None,
            Record::Spaces(_) => Some(RecordKind::Spaces),
            Record::Profiles(_) => Some(RecordKind::Profiles),
            Record::VaultNever(_) => Some(RecordKind::VaultNever),
        }
    }

    fn name(self) -> &'static str {
        match self {
            RecordKind::Session => "session",
            RecordKind::Settings => "settings",
            RecordKind::Bookmarks => "bookmarks",
            RecordKind::Curtain => "curtain",
            RecordKind::Spaces => "spaces",
            RecordKind::Profiles => "profiles",
            RecordKind::VaultNever => "vault_never",
        }
    }

    /// Is the kind kept in the world's file (so a failed read of the world's file makes it
    /// read-only), and not in a profile's own? The settings and the list of profiles are; every other
    /// kind is the current profile's.
    fn is_world(self) -> bool {
        matches!(
            self,
            RecordKind::Settings | RecordKind::Profiles | RecordKind::VaultNever
        )
    }
}

/// Which file a record goes to (P5): the world's (`Settings` and `Profiles`: global, the same
/// whichever profile is open) or the current profile's (everything else, `Spaces` and `Session`
/// included). Personal's file is the world's, so for Personal both are one file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dest {
    World,
    Profile,
}

/// The file `record` is written to. A `match` with no wildcard: a kind of record added to the store
/// is a compile error here until someone decides whose file it belongs in.
pub fn dest_of(record: &Record) -> Dest {
    match record {
        // One vault per world (P4 decision 16): its Never list is the world's.
        Record::Settings(_) | Record::Profiles(_) | Record::VaultNever(_) => Dest::World,
        Record::Session(_)
        | Record::Visit { .. }
        | Record::Icon { .. }
        | Record::Download { .. }
        | Record::Bookmarks(_)
        | Record::CurtainHost { .. }
        | Record::SiteZoom { .. }
        | Record::SiteZoomsCleared
        | Record::VisitRemoved { .. }
        | Record::HistoryCleared { .. }
        | Record::Spaces(_) => Dest::Profile,
    }
}

/// The profile whose file is open besides the world's: any profile but Personal (Personal's file is
/// the world's, so it has no writer of its own). Only one is open at a time.
struct OpenProfile {
    id: ProfileId,
    writer: WriterHandle,
}

/// What `AppHost::delete_profile` did: the WebKit stores to erase (`Effect::EraseStore`), and how
/// removing the files went.
#[derive(Debug)]
pub struct DeleteOutcome {
    pub stores: Vec<StoreKey>,
    pub result: Result<(), StoreError>,
    /// The profile's database file is still on disk (removing it failed): the person is told, and
    /// the folder is listed for the next launch to try again (`emblem_store::note_pending_remove`).
    pub files_left: bool,
}

/// The app side of the engine: records go to the writers, replies wait for whoever asked
/// (`replies::Replies`: the window takes its own out by id, `take_reply`; the script socket's router
/// claims the ids of the requests it parks and has them delivered straight to it, `claim_outcome`).
///
/// **Two files (P5).** The world's file takes the settings and the list of profiles (`Dest::World`)
/// and, while Personal is the current profile, everything else too: Personal's file *is* the world's,
/// one file, one lock, one writer. While another profile is current, its own file, opened on first
/// use and held until the person leaves it (one at a time), takes everything else (`Dest::Profile`).
/// A record for a profile that has no open file is dropped, never sent to the world's file (that
/// would write one profile's history into another's). `enter_profile` changes which one is current.
///
/// A kind in `read_only` (its load at launch failed with a store error, so what is on disk was
/// not read and may well be good) is never written this run: each such record is dropped, and
/// the first one of each kind is logged and, unless the launch notice already said so for that kind
/// (`announce`), signalled (`take_withheld`: the browser says so in the notice bar, once per kind
/// per run). Without this, the blank tab the app opens in place of an
/// unreadable session would overwrite the stored session within a second (I2).
pub struct AppHost {
    /// The world's file's writer.
    world: Option<WriterHandle>,
    /// The open file of the current profile when it is not Personal.
    other: Option<OpenProfile>,
    /// The current profile: where `Dest::Profile` records go.
    current: ProfileId,
    /// No profile's file is open to write to (the last resort of a switch that could not even go
    /// back): `Dest::Profile` records are dropped, never sent to the world's file.
    detached: bool,
    /// The world's folder, where `Profiles/<id>` is. `None` for a host that has no profiles (a
    /// test of something else): `enter_profile` then fails.
    world_dir: Option<PathBuf>,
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
    /// A profile that was deleted left its database file behind (`DeleteOutcome::files_left`) since
    /// `take_files_left`.
    files_left: bool,
    /// The world's file has `Settings::welcome_shown` set: it was read so at launch, or the first
    /// settings record that set it was written at once (`persist`).
    marker_on_disk: bool,
    /// The agent activity log (ADR-010 decision 8): its writer, each session's folder, the
    /// viewer's records (`activity`).
    activity: crate::activity::ActivityLog,
}

impl AppHost {
    /// A host over the world's writer, with Personal current. (`with_world_dir` and
    /// `with_open_profile` say more.)
    pub fn new(
        writer: WriterHandle,
        pid_file: Option<PathBuf>,
        read_only: BTreeSet<RecordKind>,
    ) -> AppHost {
        AppHost {
            world: Some(writer),
            other: None,
            current: ProfileId::personal(),
            detached: false,
            world_dir: None,
            read_only,
            told: BTreeSet::new(),
            withheld: Vec::new(),
            dropped: BTreeSet::new(),
            announced: BTreeSet::new(),
            replies: Replies::default(),
            pid_file,
            files_left: false,
            marker_on_disk: false,
            activity: crate::activity::ActivityLog::default(),
        }
    }

    /// The world's file already has the Welcome page's marker (it was read so at launch): no
    /// settings record has to be written at once for it.
    pub fn with_marker_on_disk(mut self, on_disk: bool) -> AppHost {
        self.marker_on_disk = on_disk;
        self
    }

    /// Says where the world's folder is, so that `enter_profile` can open another profile's file in
    /// `<dir>/Profiles/<id>`.
    pub fn with_world_dir(mut self, dir: PathBuf) -> AppHost {
        self.world_dir = Some(dir);
        self
    }

    /// The host starts with profile `id` (not Personal) current, its file open under `writer`.
    pub fn with_open_profile(mut self, id: ProfileId, writer: WriterHandle) -> AppHost {
        if !id.is_personal() {
            self.current = id.clone();
            self.other = Some(OpenProfile { id, writer });
        }
        self
    }

    /// The profile whose file takes the records that are not the world's.
    pub fn current_profile(&self) -> &ProfileId {
        &self.current
    }

    /// The world's folder on disk (`None` in unit-test hosts built without a world folder).
    pub fn world_dir(&self) -> Option<&Path> {
        self.world_dir.as_deref()
    }

    /// The current profile's folder, where its agent activity log is (`None` without a world
    /// folder).
    pub fn profile_dir(&self) -> Option<PathBuf> {
        self.world_dir
            .as_deref()
            .map(|world| emblem_store::profile_folder(world, &self.current))
    }

    /// What Settings › Agent activity shows of the current profile's log (`activity`).
    pub fn agent_activity(&self) -> Vec<emblem_domain::agent_activity::ViewGroup> {
        self.profile_dir()
            .map(|folder| self.activity.view(&folder))
            .unwrap_or_default()
    }

    /// Deletes the current profile's agent activity log (both files).
    pub fn clear_agent_activity(&mut self) -> Result<(), StoreError> {
        let folder = self
            .profile_dir()
            .ok_or_else(|| StoreError::Io("no world folder".to_owned()))?;
        self.activity.clear(&folder)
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

    /// Did a profile delete since the last call leave the profile's database file behind? Taken out.
    /// The answer of `profile.delete` says so (`with_delete_answer`), and the notice bar tells the
    /// person.
    pub fn take_files_left(&mut self) -> bool {
        std::mem::take(&mut self.files_left)
    }

    /// Writes what the writers hold now, in the world's file and in the open profile's, and waits for
    /// it (a test reads the files, or times what a switch waits for).
    #[cfg(test)]
    pub(crate) fn flush(&self) {
        for writer in self
            .world
            .iter()
            .chain(self.other.iter().map(|open| &open.writer))
        {
            if let Err(e) = writer.with_store(|_| ()) {
                log(&format!("flush: {e}"));
            }
        }
    }

    /// How many write transactions the world's writer has committed so far (a test checks that an
    /// immediate write landed before the debounce window closed, without opening a locked file on
    /// Windows).
    #[cfg(test)]
    pub(crate) fn world_write_count(&self) -> u64 {
        self.world.as_ref().map_or(0, |w| w.stats().writes())
    }

    /// The window's reply for `id`, taken out (an id the router claimed never waits here).
    pub fn take_reply(&mut self, id: ReplyId) -> Option<Result<Value, EngineError>> {
        self.replies.take(id)
    }

    /// The writer of the current profile's file: the world's for Personal, the open profile's for
    /// any other, and none (records are dropped) for a profile with no open file.
    fn profile_writer(&self) -> Option<&WriterHandle> {
        if self.detached {
            None
        } else if self.current.is_personal() {
            self.world.as_ref()
        } else {
            self.other
                .as_ref()
                .filter(|open| open.id == self.current)
                .map(|open| &open.writer)
        }
    }

    /// Lets go of the open non-Personal profile: its pending records are written, its writer stops
    /// and its file's lock is freed (so another Emblem, or this one later, can open it).
    fn close_other(&mut self) {
        if let Some(open) = self.other.take()
            && let Err(e) = open.writer.shutdown()
        {
            log(&format!("the writer of profile {} failed: {e}", open.id));
        }
    }

    /// Makes `target` the current profile: from now on the records that are not the world's go to its
    /// file. The file of a profile other than Personal is opened here, for the first time or again
    /// (`Store::open_profile`: the same lock, format stamp and refusal of a newer file as any open),
    /// and what it holds is read (`load_profile_part`); Personal's is the world's file, which stays
    /// open for the whole run, so it is read through its writer, after what the writer holds is
    /// written. The profile that is left has its pending records written first and, unless it is
    /// Personal, its file closed: only one other file is open at a time.
    ///
    /// On `Err` nothing changed: the host still writes to the profile it did. The file that could
    /// not be opened is untouched (a newer Emblem's is refused before any write).
    pub fn enter_profile(
        &mut self,
        target: &ProfileId,
        clock: &Arc<dyn Clock + Send + Sync>,
    ) -> Result<ProfilePart, StoreError> {
        let world_dir = self
            .world_dir
            .clone()
            .ok_or_else(|| StoreError::Io("no world folder to find the profile in".to_owned()))?;
        let part = if target.is_personal() {
            let world = self
                .world
                .as_ref()
                .ok_or_else(|| StoreError::Io("the world's writer is gone".to_owned()))?;
            let clock = Arc::clone(clock);
            let part = world.with_store(move |store| load_profile_part(store, clock.as_ref()))?;
            self.close_other();
            part
        } else {
            // Coming back to the profile that is open: its file is closed (and so written) first, or
            // the open below would be refused as a second open.
            if self.other.as_ref().is_some_and(|open| open.id == *target) {
                self.close_other();
            }
            let store = Store::open_profile(&world_dir, target)?;
            let part = load_profile_part(&store, clock.as_ref());
            let writer = spawn_writer(store);
            self.close_other();
            self.other = Some(OpenProfile {
                id: target.clone(),
                writer,
            });
            part
        };
        self.current = target.clone();
        self.detached = false;
        // The world's kinds are what this host read at launch; the profile's are the ones its
        // file just gave (a failed read there is read-only for as long as this profile is current).
        self.read_only.retain(|kind| kind.is_world());
        self.read_only.extend(part.read_only.iter().copied());
        // A kind told about before is told again if it is dropped again in another profile.
        self.told.retain(|kind| kind.is_world());
        Ok(part)
    }

    /// Nothing but this host's own pending records can be written to any profile's file until
    /// `enter_profile` succeeds: the last resort when a switch could not even go back to where it
    /// was. The open profile's file is closed; Personal's (the world's) stays for the settings and
    /// the list of profiles.
    pub(crate) fn detach(&mut self) {
        self.close_other();
        self.current = ProfileId::personal();
        self.detached = true;
    }

    /// Takes away a profile that is not current: reads its signed-out spaces from its file, removes
    /// the file and its folder (`emblem_store::remove_profile`: single-file removes, never recursive,
    /// never Personal), and says which WebKit stores to erase: the profile's own, and each of its
    /// spaces that was signed out (`Space::shares_sign_ins` false). The caller sends the
    /// `Effect::EraseStore`s. A profile whose file cannot be read still has its folder removed and its
    /// own store erased; its signed-out spaces' stores cannot be named then, and the log says so.
    ///
    /// Refuses (`result` is `Err`, nothing removed, no store to erase) the current profile and
    /// Personal. A file that could not be removed (it is open somewhere) has its stores kept too.
    pub fn delete_profile(&mut self, id: &ProfileId, clock: &dyn Clock) -> DeleteOutcome {
        let refused = |why: &str| DeleteOutcome {
            stores: Vec::new(),
            result: Err(StoreError::Io(why.to_owned())),
            files_left: false,
        };
        let Some(world_dir) = self.world_dir.clone() else {
            return refused("no world folder to find the profile in");
        };
        if id.is_personal() || *id == self.current {
            return refused("the current profile and Personal are not deleted");
        }
        let mut stores = vec![StoreKey::Profile(id.clone())];
        let file = emblem_store::profile_folder(&world_dir, id).join("emblem.redb");
        if file.exists() {
            let spaces = Store::open_profile(&world_dir, id)
                .and_then(|store| store.load_spaces_stored(clock));
            match spaces {
                Ok(Some(spaces)) => stores.extend(
                    spaces
                        .list()
                        .iter()
                        .filter(|space| !space.shares_sign_ins)
                        .map(|space| StoreKey::Space(id.clone(), space.id)),
                ),
                Ok(None) => {}
                Err(e) => log(&format!(
                    "profile {id}: its spaces could not be read ({e}); the stores of its \
                     signed-out spaces are not erased"
                )),
            }
        }
        let result = emblem_store::remove_profile(&world_dir, id);
        // A file that is still there (open elsewhere) is a profile that was not deleted: its
        // sign-ins stay, and so do the stores that hold them. The profile is gone from the list
        // already, so nothing would try again: the folder is noted for the next launch.
        let files_left = file.exists();
        if files_left {
            stores.clear();
            if let Err(e) = emblem_store::note_pending_remove(&world_dir, id) {
                log(&format!(
                    "profile {id}: its folder could not be listed for the next launch: {e}"
                ));
            }
        }
        DeleteOutcome {
            stores,
            result,
            files_left,
        }
    }

    /// Removes the pid file, then writes what is pending and stops the writers (the open profile's
    /// first), which frees the files' locks. The pid file goes first: once the lock is free another
    /// Emblem may take the world and write its own, which ours must not remove. Records that come
    /// after are dropped. Safe to call twice.
    pub fn shutdown(&mut self) {
        if let Some(file) = self.pid_file.take()
            && let Err(e) = std::fs::remove_file(&file)
        {
            log(&format!("{}: {e}", file.display()));
        }
        self.close_other();
        if let Some(writer) = self.world.take()
            && let Err(e) = writer.shutdown()
        {
            log(&format!("the profile writer failed: {e}"));
        }
        self.activity.shutdown();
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
        // The settings record that first sets the Welcome page's marker is written now, not when
        // the writer's window closes: a crash in that window would lose it and show the page again
        // (Review Focus 3). Once per world; every other record waits as before.
        let marker =
            !self.marker_on_disk && matches!(p.get(), Record::Settings(s) if s.welcome_shown);
        let writer = match dest_of(p.get()) {
            Dest::World => self.world.as_ref(),
            Dest::Profile => self.profile_writer(),
        };
        if let Some(writer) = writer {
            writer.submit(p);
            if marker {
                // `with_store` writes what is pending before it runs, and waits for it.
                match writer.with_store(|_| ()) {
                    Ok(()) => self.marker_on_disk = true,
                    Err(e) => log(&format!("the Welcome marker was not written at once: {e}")),
                }
            }
        }
    }

    /// ADR-010 decision 8: a line of the agent activity log, for the folder of the profile its
    /// session began in (`activity`).
    fn activity(&mut self, record: emblem_domain::agent_activity::ActivityRecord) {
        let current = self.profile_dir();
        self.activity.record(current, record);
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
    /// `Effect::FocusWindow`: the window to bring to the front (`ui::windows::raise`).
    pub raise: Option<emblem_primitives::WindowId>,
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
    /// `Effect::SwitchProfile` and `Effect::DeleteProfile`, in the order the engine sent them: the
    /// app owns the stores and the profile folders (`apply_profile_ops`).
    pub profile_ops: Vec<ProfileOp>,
    /// `Effect::ChooseSavePath` (P3e): the tab, the kind and the suggested name of a save panel to
    /// show (`page_tools::choose_save_path`).
    pub save_paths: Vec<(TabId, emblem_engine::SaveKind, String)>,
    /// `Effect::Share` (P3e): the addresses to show the share picker for (`page_tools::share`).
    pub shares: Vec<SiteUrl>,
    /// The vault's effects (P4), in order, for `vault::effects::run`. None holds a secret.
    pub vault: Vec<Effect>,
    /// `Effect::AskAgentSession` (ADR-010 decision 3): agents asking to use this profile, for the
    /// person to approve or deny in the approval sheet (`agent_session::AgentBoard`).
    pub agent_asks: Vec<AgentAsk>,
    /// `Effect::AskAgentOrigin` (ADR-010 decision 4): agent sessions asking for an origin grant,
    /// for the person to allow or deny in the same bar (`agent_session::AgentBoard`).
    pub origin_asks: Vec<OriginAsk>,
    /// `Effect::AskAgentConfirm` (ADR-010 decision 5, MCP 3e-i): agent calls held until the person
    /// allows or denies them in the same bar (`agent_session::AgentBoard`).
    pub confirm_asks: Vec<HeldAsk>,
    /// `Effect::ProveAgentConfirm` (MCP 3e-ii): held calls on high-risk sites the person allowed,
    /// for the vault's authenticator (Touch ID or the Mac's password) to ask about.
    pub proofs: Vec<ProveAsk>,
}

/// A held call on a high-risk site the person allowed (`Effect::ProveAgentConfirm`): the
/// authenticator is asked with `ask.auth_reason(<client>)`, and its answer goes back with `reply`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProveAsk {
    pub reply: ReplyId,
    pub session: u64,
    pub ask: emblem_domain::consequence::ConfirmAsk,
}

/// An agent session's consequential call, held for the person (`Effect::AskAgentConfirm`): the
/// session, the tab and its title, and what the call would do (`ask`: no typed value, no raw
/// address).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldAsk {
    pub reply: ReplyId,
    pub session: u64,
    pub tab: Option<TabId>,
    pub title: String,
    pub ask: emblem_domain::consequence::ConfirmAsk,
}

/// An agent session asking to act on, or use developer tools on, the origin of a tab's page
/// (`Effect::AskAgentOrigin`): the session, the tab and its title, the origin and the level.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OriginAsk {
    pub reply: ReplyId,
    pub session: u64,
    pub tab: TabId,
    pub origin: String,
    pub level: emblem_engine::agent_access::OriginLevel,
    pub title: String,
}

/// An agent asking to use this profile (`Effect::AskAgentSession`): what it said (`client`,
/// `version`, `mode`) and who the script router saw on the socket (`peer`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AgentAsk {
    pub reply: ReplyId,
    pub client: String,
    pub version: String,
    pub mode: emblem_engine::agent_access::AgentMode,
    pub peer: Option<Value>,
}

/// The window's look at Settings › Agent access after a call or an event (ADR-010 decision 3): when
/// it went from on to off, every session ends in the window (`AgentBoard::access`), every approval
/// the sheet still showed is answered `AGENT_ACCESS_OFF` in the engine, and the ids of the sessions
/// that were live are returned, for the script router to stop (`Router::stop_all` with
/// `SessionEnd::AccessOff`: their waiting requests answered, their connections closed; its news
/// hands each to `Engine::end_agent_session`, which answers the session's origin asks and held
/// calls and writes its one `ended` record). `None` for anything else.
pub fn agent_access_now(
    board: &mut crate::agent_session::AgentBoard,
    engine: &mut Engine,
    host: &mut dyn Host,
) -> Option<Vec<u64>> {
    let ended = board.access(engine.snapshot().settings.agent_access)?;
    engine.deny_agent_session_asks(host);
    Some(ended)
}

/// Does this computer offer Full access to agents (ADR-015)? While Settings does, and on macOS only:
/// Windows gets it when its proof is tested there (parity `G-05`).
pub fn offers_full_access(state: &emblem_domain::BrowserState) -> bool {
    state.settings.agent_full_access && !crate::ui::os_copy::IS_WINDOWS
}

/// What the engine asked of the app about profiles (P5): enter a profile (`Effect::SwitchProfile`),
/// or take one away (`Effect::DeleteProfile`). Deleting the current profile arrives as a switch to
/// Personal and then the delete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProfileOp {
    Switch(ProfileId),
    Delete(ProfileId),
}

/// The `WebEngine` the engine runs: `Effect::Timer`, `Effect::FocusField`, `Effect::FetchIcon`,
/// `Effect::OpenExternal`, `Effect::RevealInFinder`, `Effect::CopyText`, `Effect::UpdateFetchFeed`,
/// `Effect::UpdateStage`, `Effect::SwitchProfile`, `Effect::DeleteProfile`, `Effect::ChooseSavePath`,
/// `Effect::Share`, `Effect::AskAgentSession`, `Effect::AskAgentOrigin`, `Effect::AskAgentConfirm` and `Effect::ProveAgentConfirm` are the app's, and so are the vault's (`Effect::Vault*`, P4) (they are kept for `app` to act on
/// once `execute` returns), every other effect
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

    fn seed_download_ids(&mut self, next: u64) {
        self.page.seed_download_ids(next);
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
            // The app's windows follow the state (`ui::windows`): opening and closing one needs no
            // word of its own.
            Effect::OpenWindow { .. } | Effect::CloseWindow { .. } => Ok(None),
            Effect::FocusWindow { id } => {
                self.owed.raise = Some(*id);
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
            // The app owns the stores and the profile folders; the page side has nothing to do.
            // The browser acts on them once `execute` returns (`apply_profile_ops`), in order.
            Effect::SwitchProfile { profile } => {
                self.owed
                    .profile_ops
                    .push(ProfileOp::Switch(profile.clone()));
                Ok(None)
            }
            Effect::DeleteProfile { profile } => {
                self.owed
                    .profile_ops
                    .push(ProfileOp::Delete(profile.clone()));
                Ok(None)
            }
            // P3e: the save panel and the share picker are the app's.
            Effect::ChooseSavePath { tab, kind, name } => {
                self.owed.save_paths.push((*tab, *kind, name.clone()));
                Ok(None)
            }
            Effect::Share { url } => {
                self.owed.shares.push(url.clone());
                Ok(None)
            }
            // ADR-010: the person answers an agent's ask in Emblem's own window.
            Effect::AskAgentSession {
                reply,
                client,
                version,
                mode,
                peer,
            } => {
                self.owed.agent_asks.push(AgentAsk {
                    reply: *reply,
                    client: client.clone(),
                    version: version.clone(),
                    mode: *mode,
                    peer: peer.clone(),
                });
                Ok(None)
            }
            // ADR-010: the person answers an origin ask in the same bar.
            Effect::AskAgentOrigin {
                reply,
                session,
                tab,
                origin,
                level,
                title,
            } => {
                self.owed.origin_asks.push(OriginAsk {
                    reply: *reply,
                    session: *session,
                    tab: *tab,
                    origin: origin.to_string(),
                    level: *level,
                    title: title.clone(),
                });
                Ok(None)
            }
            // ADR-010 decision 5: the person allows or denies a held call in the same bar.
            Effect::AskAgentConfirm {
                reply,
                session,
                tab,
                title,
                ask,
            } => {
                self.owed.confirm_asks.push(HeldAsk {
                    reply: *reply,
                    session: *session,
                    tab: *tab,
                    title: title.clone(),
                    ask: ask.clone(),
                });
                Ok(None)
            }
            // MCP 3e-ii: Touch ID or the Mac's password for a high-risk held call allowed.
            Effect::ProveAgentConfirm {
                reply,
                session,
                ask,
            } => {
                self.owed.proofs.push(ProveAsk {
                    reply: *reply,
                    session: *session,
                    ask: ask.clone(),
                });
                Ok(None)
            }
            // P4: the vault's effects are the app's (`vault::effects::run`, after the call).
            Effect::VaultLoadIndex
            | Effect::VaultFill { .. }
            | Effect::VaultCompare { .. }
            | Effect::VaultSave { .. }
            | Effect::VaultDropHold { .. }
            | Effect::VaultDropPad { .. }
            | Effect::VaultReveal { .. }
            | Effect::VaultCopyPassword { .. }
            | Effect::VaultEdit { .. }
            | Effect::VaultDelete { .. }
            | Effect::VaultImport { .. }
            | Effect::VaultTrashFile => {
                self.owed.vault.push(e.clone());
                Ok(None)
            }
            // The `passwords` flag changed: the web engine installs or removes the forms script.
            Effect::SetFormsEnabled { .. } | Effect::VaultCheckSignIn { .. } => self.page.apply(e),
            other => self.page.apply(other),
        }
    }
}

/// The web engine of the app.
pub type Web = AppWeb<PageEngine>;

// ---- the profile, before the window ----------------------------------------------------------

/// The profile as it was on disk at launch: the world's file, the current profile's file when it is
/// not Personal, and what they held.
pub struct Profile {
    /// The world's folder (`profile_dir`): the world's file, the pid file, the script socket and the
    /// `Profiles/<id>` folders are in it.
    pub dir: PathBuf,
    /// Our pid file, when it could be written.
    pub pid_file: Option<PathBuf>,
    /// The world's file.
    pub store: Store,
    /// The file of the current profile when it is not Personal (Personal's is `store`).
    pub other: Option<(ProfileId, Store)>,
    pub settings: Settings,
    /// The list of profiles, with the profile that was opened as current.
    pub profiles: Profiles,
    /// The vault's Never sites (the world's file, P4).
    pub vault_never: BTreeSet<String>,
    /// What the open profile's file held (the world's file for Personal).
    pub part: ProfilePart,
    /// A profile that was to be opened and could not be (the reason is the text): the run is in
    /// Personal, and the person is told.
    pub fell_back: Option<(ProfileId, String)>,
    /// The kinds whose load failed (a store error, not a record set aside): `AppHost` writes none of
    /// them this run. The world's kinds and the open profile's together.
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
    /// The zoom of each site (`Store::load_zoom`). The default is none, for a reader that does not
    /// know it.
    fn load_zoom(&self) -> Result<Zoom, StoreError> {
        Ok(Zoom::default())
    }
    /// The profile's spaces, or `None` when its file has no usable spaces row (`Store::load_spaces_stored`).
    /// The default is none, for a reader that does not know spaces.
    fn load_spaces(&self, _clock: &dyn Clock) -> Result<Option<Spaces>, StoreError> {
        Ok(None)
    }
    /// The list of profiles (the world's file), `Profiles::default()` when there is none. The default
    /// is that, for a reader that does not know profiles.
    fn load_profiles(&self, _clock: &dyn Clock) -> Result<Profiles, StoreError> {
        Ok(Profiles::default())
    }
    /// The vault's Never sites (the world's file, P4). The default is none, for a reader that does
    /// not know the vault.
    fn load_vault_never(&self, _clock: &dyn Clock) -> Result<BTreeSet<String>, StoreError> {
        Ok(BTreeSet::new())
    }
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
    fn load_zoom(&self) -> Result<Zoom, StoreError> {
        Store::load_zoom(self)
    }
    fn load_spaces(&self, clock: &dyn Clock) -> Result<Option<Spaces>, StoreError> {
        Store::load_spaces_stored(self, clock)
    }
    fn load_profiles(&self, clock: &dyn Clock) -> Result<Profiles, StoreError> {
        Store::load_profiles(self, clock)
    }
    fn load_vault_never(&self, clock: &dyn Clock) -> Result<BTreeSet<String>, StoreError> {
        Store::load_vault_never(self, clock)
    }
}

/// What a profile's own file holds, read (`load_profile_part`).
#[derive(Debug)]
pub struct ProfilePart {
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
    /// The zoom of each site (`Store::load_zoom`).
    pub zoom: Zoom,
    /// The profile's spaces, or `None` when its file has none yet (a new profile, or one written before
    /// spaces): the state then starts with `home_spaces`.
    pub spaces: Option<Spaces>,
    /// The kinds of this profile's file whose load failed.
    pub read_only: BTreeSet<RecordKind>,
}

impl ProfilePart {
    /// A profile with nothing in it, for when no file could be read at all.
    pub fn empty() -> ProfilePart {
        ProfilePart {
            session: None,
            history: History::default(),
            icons: BTreeMap::new(),
            icon_order: Vec::new(),
            downloads: BTreeMap::new(),
            bookmarks: BookmarkTree::new(),
            bookmarks_outcome: BookmarksOutcome::Clean,
            curtain: CurtainLoad::default(),
            zoom: Zoom::default(),
            spaces: None,
            read_only: BTreeSet::new(),
        }
    }

    /// The domain's view of it, for `BrowserState::enter_profile`, and the session to restore. The
    /// spaces are the stored ones, or one home space named after `profile`.
    pub fn into_parts(
        self,
        profile: &emblem_domain::Profile,
    ) -> (ProfileParts, Option<SessionDoc>) {
        let ProfilePart {
            session,
            history,
            icons,
            icon_order,
            downloads,
            bookmarks,
            bookmarks_outcome: _,
            curtain,
            zoom,
            spaces,
            read_only: _,
        } = self;
        let parts = ProfileParts {
            spaces: spaces.unwrap_or_else(|| home_spaces(profile)),
            history,
            icons,
            icon_order,
            downloads,
            bookmarks,
            curtain: curtain.curtain,
            zoom,
        };
        (parts, session)
    }
}

/// What the world's file holds: the settings (global), the list of profiles, and which of them could
/// not be read.
#[derive(Debug)]
pub struct WorldPart {
    pub settings: Settings,
    pub profiles: Profiles,
    /// The vault's Never sites (P4).
    pub vault_never: BTreeSet<String>,
    pub read_only: BTreeSet<RecordKind>,
}

/// The settings, session, history, icons, downloads and bookmarks of a profile, and which of them
/// must not be written: the world's part and the profile's together, for Personal (whose file is the
/// world's). The launch reads the two parts one at a time (`open_profile_in`: the profile's file is
/// not always the world's); this is how the tests read a world as one.
#[cfg(test)]
#[derive(Debug)]
pub struct Loaded {
    pub settings: Settings,
    pub profiles: Profiles,
    pub session: Option<SessionDoc>,
    pub history: History,
    pub icons: BTreeMap<IconKey, Png>,
    /// The sites of `icons`, the least recently used first (`ProfilePart::icon_order`).
    pub icon_order: Vec<IconKey>,
    pub downloads: BTreeMap<DownloadId, DownloadEntry>,
    pub bookmarks: BookmarkTree,
    pub bookmarks_outcome: BookmarksOutcome,
    pub curtain: CurtainLoad,
    pub spaces: Option<Spaces>,
    pub read_only: BTreeSet<RecordKind>,
}

/// Loads the world's part: the settings and the list of profiles. A part that cannot be read is
/// logged and starts at its default; a store *error* (`Err`, not a record the store set aside) makes
/// the kind read-only for the run (I2): the default settings must never overwrite the person's, nor
/// the one-profile list the real one (the other profiles' files would have no way in).
pub fn load_world_part(store: &impl ProfileReads, clock: &dyn Clock) -> WorldPart {
    let mut read_only = BTreeSet::new();
    let settings = store.load_settings(clock).unwrap_or_else(|e| {
        log(&format!("settings: {e}; using the defaults"));
        read_only.insert(RecordKind::Settings);
        Settings::default()
    });
    let profiles = store.load_profiles(clock).unwrap_or_else(|e| {
        log(&format!("profiles: {e}; using Personal alone"));
        read_only.insert(RecordKind::Profiles);
        Profiles::default()
    });
    let vault_never = store.load_vault_never(clock).unwrap_or_else(|e| {
        log(&format!("vault_never: {e}; starting with none"));
        read_only.insert(RecordKind::VaultNever);
        BTreeSet::new()
    });
    WorldPart {
        settings,
        profiles,
        vault_never,
        read_only,
    }
}

/// Loads a profile's own part. A part that cannot be read is logged and starts empty (or at its
/// defaults). A record the store could read but not parse was set aside by the store and comes back
/// `Ok` (empty), so its kind stays writable; a store *error* (`Err`) means what is on disk was not
/// read at all, so the session, the bookmarks, the spaces or the Curtain become read-only for the
/// run (I2): the empty tree the app starts with must never overwrite the person's bookmarks.
/// History, icons and downloads are written per row, never as a whole document, so they stay
/// writable, and so do the zoomed sites: a row written after a failed read holds the level the person
/// just gave that site, whatever was there. The Curtain's rows are written per row too, but a store *error* reading the table means
/// the hidden items on disk were not seen: it is read-only as well (a new rule for a host would
/// replace that host's real row with a list that is missing what was there).
pub fn load_profile_part(store: &impl ProfileReads, clock: &dyn Clock) -> ProfilePart {
    let mut read_only = BTreeSet::new();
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
    let zoom = store.load_zoom().unwrap_or_else(|e| {
        log(&format!("zoomed sites: {e}; starting with none"));
        Zoom::default()
    });
    let spaces = store.load_spaces(clock).unwrap_or_else(|e| {
        log(&format!("spaces: {e}; starting with the default"));
        read_only.insert(RecordKind::Spaces);
        None
    });
    ProfilePart {
        session,
        history,
        icons,
        icon_order,
        downloads,
        bookmarks,
        bookmarks_outcome,
        curtain,
        zoom,
        spaces,
        read_only,
    }
}

/// Loads the world's part and the profile's part from one file, as for Personal (whose file is the
/// world's): see `load_world_part` and `load_profile_part`.
#[cfg(test)]
pub fn load_parts(store: &impl ProfileReads, clock: &dyn Clock) -> Loaded {
    let WorldPart {
        settings,
        profiles,
        vault_never: _,
        mut read_only,
    } = load_world_part(store, clock);
    let ProfilePart {
        session,
        history,
        icons,
        icon_order,
        downloads,
        bookmarks,
        bookmarks_outcome,
        curtain,
        zoom: _,
        spaces,
        read_only: profile_read_only,
    } = load_profile_part(store, clock);
    read_only.extend(profile_read_only);
    Loaded {
        settings,
        profiles,
        session,
        history,
        icons,
        icon_order,
        downloads,
        bookmarks,
        bookmarks_outcome,
        curtain,
        spaces,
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

/// The home folder (`$HOME` on macOS/Unix, `%USERPROFILE%` on Windows).
#[cfg(not(windows))]
pub fn home() -> Result<PathBuf, OpenError> {
    std::env::var_os("HOME")
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| OpenError::Failed("HOME is not set".to_owned()))
}

/// The home folder (`%USERPROFILE%`, falling back to `%LOCALAPPDATA%` or `$HOME`).
#[cfg(windows)]
pub fn home() -> Result<PathBuf, OpenError> {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("LOCALAPPDATA"))
        .or_else(|| std::env::var_os("HOME"))
        .filter(|h| !h.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| OpenError::Failed("USERPROFILE is not set".to_owned()))
}

/// Which profile this launch opens (P5): the one the list says is current, but only while the
/// `spaces` flag is on. With the flag off the browser is as it was before profiles existed, so it
/// opens Personal, the world's own file, whatever the list says (it keeps saying it, and turning the
/// flag on again brings that profile back).
pub fn profile_to_open(settings: &Settings, profiles: &Profiles) -> ProfileId {
    if settings.flags.spaces {
        profiles.current().clone()
    } else {
        ProfileId::personal()
    }
}

/// `profiles` with `current` as the current profile (the list is the same, and so is the mark of
/// the ids that were used: `from_parts` counts only the list).
fn entered(profiles: &Profiles, current: &ProfileId) -> Profiles {
    Profiles::from_parts(profiles.list().to_vec(), current.clone())
        .with_next(profiles.next_number())
}

/// Opens the world's profile under `home` and loads it (`open_profile_in`).
#[cfg(not(windows))]
pub fn open_profile(home: &Path, world: &World, clock: &dyn Clock) -> Result<Profile, OpenError> {
    open_profile_in(emblem_store::profile_dir(home, world), clock)
}

/// Opens the world's profile under the OS-native data root (`emblem_store::data_root`, P7 `b1`).
pub fn open_profile_current(world: &World, clock: &dyn Clock) -> Result<Profile, OpenError> {
    #[cfg(not(windows))]
    {
        home().and_then(|h| open_profile(&h, world, clock))
    }
    #[cfg(windows)]
    {
        let root = crate::platform::data_root()
            .ok_or_else(|| OpenError::Failed("cannot locate the profile folder root".to_owned()))?;
        open_profile_in(emblem_store::profile_dir_in(&root, world), clock)
    }
}

/// Opens the world whose folder is `dir`: its file, then the list of profiles, then the file of the
/// profile that is current when it is not Personal (only that one, and only now: another profile's
/// file is opened when the person enters it). A part that cannot be read is logged and starts empty
/// (or at its defaults), and a session or settings the store failed to read is never overwritten this
/// run (`load_world_part`, `load_profile_part`). A profile that cannot be opened (its file is locked
/// or from a newer Emblem, or damaged) leaves the run in Personal and is named in `fell_back`; its
/// file is not touched, so the next launch tries it again.
pub fn open_profile_in(dir: PathBuf, clock: &dyn Clock) -> Result<Profile, OpenError> {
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
    let WorldPart {
        settings,
        profiles,
        vault_never,
        mut read_only,
    } = load_world_part(&store, clock);
    // A profile folder an earlier run could not remove: one more try, now that the list says which
    // profiles exist (an id the list has again is not touched).
    for (id, result) in emblem_store::retry_pending_removes(&dir, |id| profiles.get(id).is_some()) {
        match result {
            Ok(()) => log(&format!("profile {id}: its folder was removed at launch")),
            Err(e) => log(&format!(
                "profile {id}: its folder is still not removed ({e})"
            )),
        }
    }
    let wanted = profile_to_open(&settings, &profiles);
    let mut fell_back = None;
    let mut open = None;
    if !wanted.is_personal() {
        match Store::open_profile(&dir, &wanted) {
            Ok(profile_store) => open = Some((wanted.clone(), profile_store)),
            Err(e) => {
                log(&format!(
                    "profile {wanted} could not be opened ({e}); starting in Personal"
                ));
                fell_back = Some((wanted.clone(), e.to_string()));
            }
        }
    }
    let part = match &open {
        Some((_, profile_store)) => load_profile_part(profile_store, clock),
        None => load_profile_part(&store, clock),
    };
    read_only.extend(part.read_only.iter().copied());
    let current = open
        .as_ref()
        .map_or_else(ProfileId::personal, |(id, _)| id.clone());
    let profiles = entered(&profiles, &current);
    Ok(Profile {
        dir,
        pid_file,
        store,
        other: open,
        settings,
        profiles,
        vault_never,
        part,
        fell_back,
        read_only,
    })
}

// ---- the launch, built (one function for `main` and the tests) --------------------------------

/// What the launch knows about the machine and the world, which no file holds: the facts of the web
/// engine and the world's kind that go into the `BrowserState` (steps 6 and 7 of `main`).
#[derive(Debug, Default)]
pub struct LaunchFacts {
    /// A test world (`--world NAME`), not the real one (R9).
    pub world_is_test: bool,
    pub kill_for_test: bool,
    pub sheets_missing: bool,
    pub pip_missing: bool,
    /// The web engine can open the Web Inspector (`Capabilities::inspector`, P3e).
    pub has_inspector: bool,
    /// The web engine can run the forms script (`Capabilities::sign_in_forms`, P4).
    pub has_sign_in_forms: bool,
    /// The web engine lacks an isolated world for reading mode (`!Capabilities::isolated_world`).
    pub reader_missing: bool,
    /// The web engine lacks content-blocking rule lists (`!Capabilities::content_rules`).
    pub content_rules_missing: bool,
    /// The web engine can clear cookies and the cache (`Capabilities::clear_data`, #8).
    pub can_clear_site_data: bool,
    /// The extra Shield rules of a test world.
    pub shield_test_extra: Vec<Rule>,
    /// The updater's facts (`updater::plan`).
    pub update: emblem_domain::update::UpdateRuntime,
}

/// What the launch built from the profile it opened.
pub struct Launch {
    /// The browser's state: the world's settings and list of profiles, and the open profile's data
    /// put in the way a switch puts it (`BrowserState::enter_profile`), so the launch and a switch
    /// cannot drift apart.
    pub state: BrowserState,
    /// The open profile's saved session, for `session.restore` (`restore_params`).
    pub session: Option<SessionDoc>,
    /// The host over the world's writer, with the open profile's writer when it is not Personal.
    pub host: AppHost,
}

/// Builds the launch from the profile `open_profile_in` opened: the state and the host. `main` and
/// the tests (`profile_tests::Run::launch`) both call this, so what the app does at launch is what
/// the tests check. The caller reads what it needs from `profile` first (the launch notice, the
/// first download id, ...): it is taken apart here.
pub fn launch(profile: Profile, facts: LaunchFacts) -> Launch {
    let Profile {
        dir,
        pid_file,
        store,
        other,
        settings,
        profiles,
        vault_never,
        part,
        fell_back: _,
        read_only,
    } = profile;
    let current = profiles.current_profile().clone();
    let (parts, session) = part.into_parts(&current);
    let state = BrowserState {
        world_is_test: facts.world_is_test,
        kill_for_test: facts.kill_for_test,
        sheets_missing: facts.sheets_missing,
        pip_missing: facts.pip_missing,
        has_inspector: facts.has_inspector,
        has_sign_in_forms: facts.has_sign_in_forms,
        reader_missing: facts.reader_missing,
        content_rules_missing: facts.content_rules_missing,
        can_clear_site_data: facts.can_clear_site_data,
        shield_test_extra: facts.shield_test_extra,
        update: facts.update,
        profiles,
        // One vault per world: the Never sites are the world's (P4); `enter_profile` keeps them.
        vault: emblem_domain::VaultState {
            never: vault_never,
            ..emblem_domain::VaultState::default()
        },
        // The settings, and with them where the sidebar starts: folded exactly when the
        // `sidebar_hides` flag is on (the fold itself is never saved).
        ..BrowserState::with_settings(settings)
    }
    .enter_profile(parts);
    let mut host = AppHost::new(spawn_writer(store), pid_file, read_only)
        .with_world_dir(dir)
        .with_marker_on_disk(state.settings.welcome_shown);
    if let Some((id, profile_store)) = other {
        host = host.with_open_profile(id, spawn_writer(profile_store));
    }
    Launch {
        state,
        session,
        host,
    }
}

// ---- switching and deleting profiles ----------------------------------------------------------

/// What `profile.delete` answers once the app has removed the files (`Browser::run`): when the
/// profile's database file was left behind (`AppHost::take_files_left`) the answer has
/// `filesNotRemoved: true`, which the notice bar turns into "Profile files could not be removed".
/// Any other command, and a delete that left nothing, keep their answer.
pub fn with_delete_answer(
    command: &str,
    out: Result<Outcome<Value>, EngineError>,
    files_left: bool,
) -> Result<Outcome<Value>, EngineError> {
    match out {
        Ok(Outcome::Ready(Value::Object(mut answer)))
            if command == "profile.delete" && files_left =>
        {
            answer.insert("filesNotRemoved".to_owned(), Value::Bool(true));
            Ok(Outcome::Ready(Value::Object(answer)))
        }
        other => other,
    }
}

/// A profile the host entered, with what it held.
struct Entered {
    /// The profile that is current now: `target`, or the one the host stayed in when `target` could
    /// not be opened.
    id: ProfileId,
    part: ProfilePart,
    /// `target` and why it could not be opened, when `id` is not it.
    failed: Option<(ProfileId, String)>,
}

/// Enters `target`. When that cannot be done (its file is open elsewhere, from a newer Emblem or
/// damaged), the profile the host was in is entered again from its file, so the person is where they
/// were, with their tabs; and if even that fails, it is Personal with nothing in it and no file to
/// write to (`AppHost::detach`: nothing of it reaches any file). The caller puts the registry right
/// when `id` is not `target`.
fn enter_with_fallback(
    host: &mut AppHost,
    target: &ProfileId,
    clock: &Arc<dyn Clock + Send + Sync>,
) -> Entered {
    let why = match host.enter_profile(target, clock) {
        Ok(part) => {
            return Entered {
                id: target.clone(),
                part,
                failed: None,
            };
        }
        Err(e) => e.to_string(),
    };
    log(&format!(
        "profile {target} could not be opened ({why}); staying where you were"
    ));
    let back = host.current_profile().clone();
    match host.enter_profile(&back, clock) {
        Ok(part) => Entered {
            id: back,
            part,
            failed: Some((target.clone(), why)),
        },
        Err(again) => {
            log(&format!(
                "profile {back} could not be read again either ({again}); nothing is saved until \
                 Emblem is opened again"
            ));
            host.detach();
            Entered {
                id: ProfileId::personal(),
                part: ProfilePart::empty(),
                failed: Some((target.clone(), why)),
            }
        }
    }
}

/// What the browser tells the person after a switch (the launch notice's inputs, for the profile that
/// was entered, and a profile that could not be).
#[derive(Debug)]
pub struct SwitchReport {
    /// The profile asked for and why it could not be entered, when the browser stayed where it was.
    pub failed: Option<(ProfileId, String)>,
    /// The kinds of the entered profile's file that could not be read.
    pub read_only: BTreeSet<RecordKind>,
    pub bookmarks: BookmarksOutcome,
    pub curtain: CurtainLoad,
    /// The `passwords` flag of the state entered (P4): the web engine was told
    /// (`SetFormsEnabled`), and when it is off the app drops the vault's pads and the password
    /// shown.
    pub forms_on: bool,
}

/// The app's half of `Effect::SwitchProfile` (the engine's half destroyed the leaving profile's
/// views): the host enters `target` (`enter_with_fallback`), the engine takes the state built from
/// what that profile's file held (`Engine::install_state`, `BrowserState::enter_profile`), what the
/// leaving profile hid on its sites is taken off the pages (`SetHidden` with no rules for each
/// host), the new profile's is sent (`curtain.sync`), and the session is restored as at launch
/// (`session.restore`: R1, one view, the selected tab's).
pub fn switch_profile(
    engine: &mut Engine,
    web: &mut dyn WebEngine,
    host: &mut AppHost,
    target: &ProfileId,
    clock: &Arc<dyn Clock + Send + Sync>,
) -> SwitchReport {
    let old_hosts: Vec<String> = engine
        .snapshot()
        .curtain
        .hosts()
        .map(|(name, _)| name.to_owned())
        .collect();
    let Entered { id, part, failed } = enter_with_fallback(host, target, clock);
    let mut report = SwitchReport {
        failed,
        read_only: part.read_only.clone(),
        bookmarks: part.bookmarks_outcome,
        curtain: part.curtain.clone(),
        forms_on: false,
    };
    let profile = engine
        .snapshot()
        .profiles
        .get(&id)
        .cloned()
        .unwrap_or_else(|| emblem_domain::Profile {
            id: id.clone(),
            name: id.to_string(),
        });
    let (parts, session) = part.into_parts(&profile);
    // The engine's registry already says `target` is current; when the browser could not go there,
    // it says where the browser is (and the world's file is told, which has the other one).
    let corrected = id != *target;
    let back = Event::ProfileSwitched { profile: id };
    let applied = back.clone();
    engine.install_state(
        move |old| {
            let mut next = old.enter_profile(parts);
            if corrected {
                next.apply(&applied);
            }
            // P4: a switch does not go through `settings.set`, so the vault's flag is followed
            // here: off, the vault's runtime state goes (the index, the offer, the prompt, the
            // sign-ins in flight), as `settings.set` does with `VaultOff`.
            if !next.settings.flags.passwords {
                next.apply(&Event::VaultOff);
            }
            next
        },
        web,
        host,
    );
    // ... and the web engine is told the entered state's flag before any view is made for it
    // (`session.restore` below): on, new views get the forms script; off, it goes from every view
    // and every held password is dropped. Idempotent when the flag did not change.
    report.forms_on = engine.snapshot().settings.flags.passwords;
    if let Err(e) = web.apply(&Effect::SetFormsEnabled {
        on: report.forms_on,
    }) {
        log(&format!("profile switch: forms: {e}"));
    }
    if corrected && let Some(record) = Persisted::from_event(&back, engine.snapshot()) {
        host.persist(record);
    }
    for name in old_hosts {
        let clear = Effect::SetHidden {
            tab: None,
            host: name,
            css: String::new(),
        };
        if let Err(e) = web.apply(&clear) {
            log(&format!("profile switch: {e}"));
        }
    }
    for (command, params) in [
        ("curtain.sync", serde_json::json!({})),
        ("session.restore", restore_params(session.as_ref())),
    ] {
        if let Err(e) = engine.execute(command, params, Call::internal(), web, host) {
            log(&format!("profile switch: {command}: {e}"));
        }
    }
    report
}

/// The app's half of `Effect::DeleteProfile`: the profile's file and folder are removed
/// (`AppHost::delete_profile`) and the WebKit stores it had are erased (`Effect::EraseStore`, which
/// the web engine retries while a view still uses a store). The profile was left first (the engine
/// orders a switch to Personal before the delete).
pub fn delete_profile(
    web: &mut dyn WebEngine,
    host: &mut AppHost,
    id: &ProfileId,
    clock: &dyn Clock,
) {
    let DeleteOutcome {
        stores,
        result,
        files_left,
    } = host.delete_profile(id, clock);
    if let Err(e) = result {
        log(&format!("profile {id} was not fully removed: {e}"));
    }
    host.files_left |= files_left;
    for key in stores {
        if let Err(e) = web.apply(&Effect::EraseStore { key }) {
            log(&format!("profile {id}: erasing a WebKit store: {e}"));
        }
    }
}

/// Does what the engine asked of the app about profiles, in order (`Owed::profile_ops`); one report
/// for each switch.
pub fn apply_profile_ops(
    engine: &mut Engine,
    web: &mut dyn WebEngine,
    host: &mut AppHost,
    ops: Vec<ProfileOp>,
    clock: &Arc<dyn Clock + Send + Sync>,
) -> Vec<SwitchReport> {
    let mut reports = Vec::new();
    for op in ops {
        match op {
            ProfileOp::Switch(target) => {
                reports.push(switch_profile(engine, web, host, &target, clock));
            }
            ProfileOp::Delete(id) => delete_profile(web, host, &id, clock.as_ref()),
        }
    }
    reports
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

/// What the launch runs after `session.restore` for a new profile (`main` and the profile tests
/// both call this): `page.open {page: "welcome"}` from the window, which shows the Welcome page in
/// the blank tab the restore left (the only tab: the window has one tab, not an empty one beside
/// the page), selected, and sets `welcome_shown` as it opens. `None` for a profile that has seen
/// it, has data, or whose selected tab is private (`welcome::first_run_decision`). `state` is the
/// state after the restore; `session` the stored session it was given. A test world follows the
/// same rule with its own profile and marker (R9).
pub fn first_run(
    state: &BrowserState,
    session: Option<&SessionDoc>,
) -> Option<(&'static str, Value)> {
    let facts = crate::ui::pages::welcome::ProfileFacts::of(state, session);
    crate::ui::pages::welcome::first_run_command(&facts)
}

/// The params of `session.restore`: the stored session, or one with no tabs.
pub fn restore_params(session: Option<&SessionDoc>) -> Value {
    let doc = session
        .and_then(|doc| serde_json::to_value(doc).ok())
        .unwrap_or_else(|| serde_json::json!({ "version": 1, "tabs": [] }));
    serde_json::json!({ "doc": doc })
}

/// Predicts whether cold launch will immediately open a non-private web view (via an openable
/// command-line link or a restored selected non-blank web tab), and if so returns the exact
/// [`StoreKey`] that `session.restore` / `tab.new` will use.
///
/// Returns `None` for blank New Tab, Welcome, or internal `emblem://` launches so Windows never
/// pre-warms a WebView2 controller or spawns `msedgewebview2.exe` when no web view is needed (R1,
/// Issue #53).
#[cfg(any(windows, test))]
pub fn startup_warm_store(
    settings: &Settings,
    profiles: &Profiles,
    part: &ProfilePart,
    has_openable_link: bool,
) -> Option<StoreKey> {
    let current_profile = profiles.current();
    let fallback_spaces;
    let known = match part.spaces.as_ref() {
        Some(spaces) => spaces,
        None => {
            fallback_spaces = home_spaces(profiles.current_profile());
            &fallback_spaces
        }
    };
    let restored = part
        .session
        .clone()
        .map(|doc| doc.restore_spaces(&mut emblem_primitives::IdGen::new(), Millis(0), known));
    let show = if settings.flags.spaces {
        restored
            .as_ref()
            .map_or(emblem_primitives::SpaceId::FIRST, |r| r.current)
    } else {
        emblem_primitives::SpaceId::FIRST
    };
    let restored_wakes_web = restored.as_ref().is_some_and(|r| {
        r.strips.get(&show).is_some_and(|strip| {
            let chosen = strip
                .selected_tab()
                .or_else(|| strip.tabs.iter().find(|t| !t.pinned))
                .or_else(|| strip.tabs.first());
            chosen.is_some_and(|tab| {
                tab.life == emblem_domain::Life::Record && !tab.is_blank() && !tab.is_reader()
            })
        })
    });
    if !has_openable_link && !restored_wakes_web {
        return None;
    }
    let space = known.get(show).unwrap_or_else(|| known.current_space());
    if !space.shares_sign_ins {
        Some(StoreKey::Space(current_profile.clone(), space.id))
    } else if current_profile.is_personal() {
        Some(StoreKey::World)
    } else {
        Some(StoreKey::Profile(current_profile.clone()))
    }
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

    /// A page side that remembers the download ids it was told to number from.
    struct SeedPage(Vec<u64>);
    impl WebEngine for SeedPage {
        fn capabilities(&self) -> Capabilities {
            Capabilities::default()
        }
        fn apply(&mut self, _e: &Effect) -> Result<Option<SurfaceId>, WebError> {
            Ok(None)
        }
        fn seed_download_ids(&mut self, next: u64) {
            self.0.push(next);
        }
    }

    #[test]
    fn app_web_hands_the_download_seed_to_the_page_side() {
        // `WebEngine::seed_download_ids` is a default method that does nothing: a wrapper that does not
        // forward it would swallow the engine's call (after a profile switch) without a sound.
        let mut web = AppWeb::new(SeedPage(Vec::new()));
        web.seed_download_ids(41);
        web.seed_download_ids(7);
        assert_eq!(web.page.0, [41, 7]);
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

    /// ADR-010, MCP Phase 3c-ii: an agent's ask reaches the app (never the page side) and waits in
    /// the approval sheet's queue (`settle` puts each owed ask there): nothing answers the agent
    /// until the person does. Deny answers `Unavailable`; an approval (only the sheet's button makes
    /// one: `Browser::agent_decided`) answers a session in the mode the person chose.
    #[test]
    fn an_agent_ask_waits_in_the_sheet_until_the_person_answers() {
        use emblem_engine::agent_access::AgentMode;
        use emblem_engine::{Registry, WebEvent, cmds};
        use emblem_testkit::{FakeClock, FakeHost, FakeWeb};
        let mut engine = Engine::new(
            Registry::build(cmds::all()).unwrap(),
            BrowserState::default(), // the real profile
            Arc::new(FakeClock::new(1_000)),
        );
        let mut web = AppWeb::new(FakeWeb::new());
        let mut host = FakeHost::new();
        let on = json_value(r#"{ "key": "agent_access", "value": true }"#);
        engine
            .execute("settings.set", on, Call::ui(), &mut web, &mut host)
            .unwrap();
        let _ = web.take_owed();
        let ask = json_value(
            r#"{ "client": "claude-code", "version": "2.1", "mode": "observe",
                 "peer": { "pid": 42, "path": null, "signing": "unknown" } }"#,
        );
        let out = engine
            .execute(
                "agent.requestSession",
                ask,
                Call::script(),
                &mut web,
                &mut host,
            )
            .unwrap();
        let Outcome::Pending(reply) = out else {
            panic!("expected Pending, got {out:?}");
        };
        let owed = web.take_owed();
        assert_eq!(
            owed.agent_asks,
            vec![AgentAsk {
                reply,
                client: "claude-code".to_owned(),
                version: "2.1".to_owned(),
                mode: AgentMode::Observe,
                peer: Some(json_value(
                    r#"{ "pid": 42, "path": null, "signing": "unknown" }"#
                )),
            }]
        );
        assert!(owed.timers.contains(&(cmds::AGENT_SESSION_ASK_MS, reply)));
        // The page side never saw it.
        assert!(
            !web.page
                .applied
                .iter()
                .any(|e| matches!(e, Effect::AskAgentSession { .. }))
        );
        // Into the sheet: nothing answers the agent yet.
        let mut board = crate::agent_session::AgentBoard::default();
        for ask in owed.agent_asks {
            board.ask(ask);
        }
        assert!(host.replies.iter().all(|(r, _)| *r != reply));
        assert_eq!(board.shown().map(|a| a.ask.reply), Some(reply));
        // The person denies.
        let now = std::time::Instant::now();
        let decided = board
            .decide(reply, crate::agent_session::Choice::Deny, now)
            .unwrap();
        let event = |d: crate::agent_session::Decision| WebEvent::AgentSessionDecided {
            reply: d.reply,
            approved: d.approved,
            once: d.once,
            full: d.full,
            spaces: d.spaces,
        };
        engine
            .on_web_event(event(decided), &mut web, &mut host)
            .unwrap();
        let answers: Vec<_> = host.replies.iter().filter(|(r, _)| *r == reply).collect();
        assert_eq!(answers.len(), 1);
        let err = answers[0].1.clone().unwrap_err();
        assert_eq!(err.code, emblem_primitives::ErrorCode::Unavailable);
        assert_eq!(err.message, cmds::AGENT_SESSION_DENIED);
        // Another ask, allowed once in observe.
        let ask = json_value(r#"{ "client": "claude-code", "mode": "act" }"#);
        let Outcome::Pending(second) = engine
            .execute(
                "agent.requestSession",
                ask,
                Call::script(),
                &mut web,
                &mut host,
            )
            .unwrap()
        else {
            panic!("expected Pending");
        };
        for ask in web.take_owed().agent_asks {
            board.ask(ask);
        }
        board.lower(second, AgentMode::Observe);
        let decided = board
            .decide(second, crate::agent_session::Choice::AllowOnce, now)
            .unwrap();
        engine
            .on_web_event(event(decided), &mut web, &mut host)
            .unwrap();
        let answer = host
            .replies
            .iter()
            .find(|(r, _)| *r == second)
            .map(|(_, a)| a.clone().unwrap())
            .unwrap();
        assert_eq!(answer["mode"], "observe");
        assert_eq!(answer["once"], true);
        assert!(answer.get("full").is_none());
        // ADR-015: Settings offers Full access (on macOS), and the button's decision reaches the
        // agent's answer.
        let on = json_value(r#"{ "key": "agent_full_access", "value": true }"#);
        engine
            .execute("settings.set", on, Call::ui(), &mut web, &mut host)
            .unwrap();
        let offered = offers_full_access(engine.snapshot());
        assert_eq!(offered, !crate::ui::os_copy::IS_WINDOWS);
        board.full_access(offered);
        let ask = json_value(r#"{ "client": "claude-code", "mode": "act" }"#);
        let Outcome::Pending(third) = engine
            .execute(
                "agent.requestSession",
                ask,
                Call::script(),
                &mut web,
                &mut host,
            )
            .unwrap()
        else {
            panic!("expected Pending");
        };
        for ask in web.take_owed().agent_asks {
            board.ask(ask);
        }
        let decided = board
            .decide(third, crate::agent_session::Choice::FullAccess, now)
            .unwrap();
        engine
            .on_web_event(event(decided), &mut web, &mut host)
            .unwrap();
        let answer = host
            .replies
            .iter()
            .find(|(r, _)| *r == third)
            .map(|(_, a)| a.clone().unwrap())
            .unwrap();
        assert_eq!(answer.get("full").is_some(), offered);
        assert_eq!(answer["mode"], "act");
    }

    fn json_value(text: &str) -> Value {
        serde_json::from_str(text).unwrap()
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
        // P3e: the save panel and the share picker are the app's too.
        let choose = Effect::ChooseSavePath {
            tab: TabId(1),
            kind: emblem_engine::SaveKind::Pdf,
            name: "Page.pdf".to_owned(),
        };
        assert_eq!(web.apply(&choose), Ok(None));
        let share = Effect::Share { url: page.clone() };
        assert_eq!(web.apply(&share), Ok(None));
        // P4: the vault's effects are the app's; the forms switch is the page side's.
        let load = Effect::VaultLoadIndex;
        assert_eq!(web.apply(&load), Ok(None));
        let reveal = Effect::VaultReveal {
            login: emblem_primitives::LoginId(2),
        };
        assert_eq!(web.apply(&reveal), Ok(None));
        // MCP 3e-ii: Touch ID for a high-risk held call is the app's, never the page side's.
        let held = emblem_domain::consequence::ConfirmAsk::new(
            emblem_domain::consequence::Consequence::Submit,
            page.web_origin(),
            None,
        );
        let prove = Effect::ProveAgentConfirm {
            reply: ReplyId(9),
            session: 4,
            ask: held.clone(),
        };
        assert_eq!(web.apply(&prove), Ok(None));
        let forms = Effect::SetFormsEnabled { on: true };
        assert_eq!(web.apply(&forms), Ok(Some(SurfaceId(7))));
        let reload = Effect::Reload { tab: TabId(1) };
        assert_eq!(web.apply(&reload), Ok(Some(SurfaceId(7))));
        // A page tool of the web engine's goes to the page side.
        let print = Effect::Print { tab: TabId(1) };
        assert_eq!(web.apply(&print), Ok(Some(SurfaceId(7))));
        // The windows are the app's (`ui::windows`).
        let id = emblem_primitives::WindowId(2);
        for effect in [
            Effect::OpenWindow { id, frame: None },
            Effect::CloseWindow { id },
            Effect::FocusWindow { id },
        ] {
            assert_eq!(web.apply(&effect), Ok(None));
        }
        // The page side never sees a fetch (R2: only the bridge's NetWorker does), nor a copy, nor
        // a vault effect.
        assert_eq!(web.page.0, vec![forms, reload, print]);
        assert_eq!(
            web.take_owed(),
            Owed {
                timers: vec![(250, ReplyId(3))],
                focus_field: true,
                resize: Some((900, 600)),
                raise: Some(emblem_primitives::WindowId(2)),
                fetches: vec![IconFetch {
                    key: IconKey::of(&page).unwrap(),
                    url: page.clone(),
                    declared: vec![page.clone()],
                }],
                externals: vec![(mail, false)],
                reveals: vec![],
                copies: vec![emblem_engine::ClipText::from("https://a.test/")],
                updates: vec![],
                profile_ops: vec![],
                save_paths: vec![(
                    TabId(1),
                    emblem_engine::SaveKind::Pdf,
                    "Page.pdf".to_owned()
                )],
                shares: vec![page],
                vault: vec![load, reveal],
                agent_asks: vec![],
                origin_asks: vec![],
                confirm_asks: vec![],
                proofs: vec![ProveAsk {
                    reply: ReplyId(9),
                    session: 4,
                    ask: held,
                }],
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

    #[test]
    fn startup_warm_store_respects_r1_and_matches_session_and_spaces() {
        use emblem_domain::SessionTab;
        use emblem_primitives::SpaceId;

        let settings = Settings::default();
        let profiles = Profiles::default();

        // 1. Fresh/blank profile with no link -> None (zero WebView2 processes for Welcome/New Tab).
        let empty = ProfilePart::empty();
        assert_eq!(
            startup_warm_store(&settings, &profiles, &empty, false),
            None
        );

        // 2. Openable CLI link on fresh profile -> StoreKey::World.
        assert_eq!(
            startup_warm_store(&settings, &profiles, &empty, true),
            Some(StoreKey::World)
        );

        // 3. Restored session whose selected tab is blank or internal -> None.
        let mut part = ProfilePart::empty();
        part.session = Some(SessionDoc {
            version: 1,
            tabs: vec![
                SessionTab {
                    url: Some(SiteUrl::parse("https://example.com/").unwrap()),
                    title: "Ex".to_owned(),
                    pinned: false,
                    name: None,
                    muted: false,
                },
                SessionTab {
                    url: None,
                    title: String::new(),
                    pinned: false,
                    name: None,
                    muted: false,
                },
            ],
            selected: Some(1),
            ..SessionDoc::default()
        });
        assert_eq!(startup_warm_store(&settings, &profiles, &part, false), None);

        let mut internal_part = ProfilePart::empty();
        internal_part.session = Some(SessionDoc {
            version: 1,
            tabs: vec![SessionTab {
                url: Some(SiteUrl::parse("emblem://history").unwrap()),
                title: "History".to_owned(),
                pinned: false,
                name: None,
                muted: false,
            }],
            selected: Some(0),
            ..SessionDoc::default()
        });
        assert_eq!(
            startup_warm_store(&settings, &profiles, &internal_part, false),
            None
        );

        // 4. Restored session with selected web tab -> Some(StoreKey::World).
        let mut web_part = ProfilePart::empty();
        web_part.session = Some(SessionDoc {
            version: 1,
            tabs: vec![SessionTab {
                url: Some(SiteUrl::parse("https://example.com/").unwrap()),
                title: "Ex".to_owned(),
                pinned: false,
                name: None,
                muted: false,
            }],
            selected: Some(0),
            ..SessionDoc::default()
        });
        assert_eq!(
            startup_warm_store(&settings, &profiles, &web_part, false),
            Some(StoreKey::World)
        );

        // 5. `selected: None` picks first unpinned tab (blank -> None), or first pinned when all pinned.
        let mut pinned_and_blank = ProfilePart::empty();
        pinned_and_blank.session = Some(SessionDoc {
            version: 1,
            tabs: vec![
                SessionTab {
                    url: Some(SiteUrl::parse("https://example.com/").unwrap()),
                    title: "Pin".to_owned(),
                    pinned: true,
                    name: None,
                    muted: false,
                },
                SessionTab {
                    url: None,
                    title: String::new(),
                    pinned: false,
                    name: None,
                    muted: false,
                },
            ],
            selected: None,
            ..SessionDoc::default()
        });
        assert_eq!(
            startup_warm_store(&settings, &profiles, &pinned_and_blank, false),
            None
        );

        let mut all_pinned = ProfilePart::empty();
        all_pinned.session = Some(SessionDoc {
            version: 1,
            tabs: vec![SessionTab {
                url: Some(SiteUrl::parse("https://example.com/").unwrap()),
                title: "Pin".to_owned(),
                pinned: true,
                name: None,
                muted: false,
            }],
            selected: None,
            ..SessionDoc::default()
        });
        assert_eq!(
            startup_warm_store(&settings, &profiles, &all_pinned, false),
            Some(StoreKey::World)
        );

        // 6. Non-Personal profile -> StoreKey::Profile(p2).
        let p2 = ProfileId::parse("p2").unwrap();
        let p2_profiles = Profiles::from_parts(
            vec![
                emblem_domain::Profile {
                    id: ProfileId::personal(),
                    name: "Personal".to_owned(),
                },
                emblem_domain::Profile {
                    id: p2.clone(),
                    name: "Work".to_owned(),
                },
            ],
            p2.clone(),
        );
        assert_eq!(
            startup_warm_store(&settings, &p2_profiles, &empty, true),
            Some(StoreKey::Profile(p2.clone()))
        );

        // 7. Signed-out space: uses StoreKey::Space when `spaces` flag is on, falls back to
        //    SpaceId::FIRST (Profile(p2)) when `spaces` flag is off.
        let s2 = SpaceId::from_raw(2);
        let spaces = Spaces::from_parts(
            vec![
                emblem_domain::Space {
                    id: SpaceId::FIRST,
                    name: "Work".to_owned(),
                    icon: "🏠".to_owned(),
                    shares_sign_ins: true,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
                emblem_domain::Space {
                    id: s2,
                    name: "Isolated".to_owned(),
                    icon: "💼".to_owned(),
                    shares_sign_ins: false,
                    agent: false,
                    accent: 0,
                    new_tab: None,
                },
            ],
            s2,
        );
        let mut space_part = ProfilePart::empty();
        space_part.spaces = Some(spaces);
        space_part.session = Some(SessionDoc {
            version: 1,
            tabs: vec![SessionTab {
                url: Some(SiteUrl::parse("https://work.example/").unwrap()),
                title: "Work".to_owned(),
                pinned: false,
                name: None,
                muted: false,
            }],
            selected: Some(0),
            current_space: s2,
            ..SessionDoc::default()
        });
        let mut spaces_on = Settings::default();
        spaces_on.flags.spaces = true;
        assert_eq!(
            startup_warm_store(&spaces_on, &p2_profiles, &space_part, false),
            Some(StoreKey::Space(p2.clone(), s2))
        );
        // Flag off -> SessionRestore shows SpaceId::FIRST (empty -> no restored web tab, but CLI link uses Profile(p2)).
        assert_eq!(
            startup_warm_store(&settings, &p2_profiles, &space_part, false),
            None
        );
        assert_eq!(
            startup_warm_store(&settings, &p2_profiles, &space_part, true),
            Some(StoreKey::Profile(p2))
        );
    }
}
