//! Downloads (F8): every `WKDownload` of the engine, its delegate, its resume data, and the
//! progress timer.
//!
//! - **Where they come from.** A navigation that became a download (`delegates`: a main-frame
//!   response the page cannot show, a `Content-Disposition: attachment`, an `<a download>`), or
//!   `Effect::StartDownload` (`startDownloadUsingRequest`). Each gets an id (`DownloadId`, from
//!   `DownloadSetup::first_id`) and a `DownloadDelegate`. Its `Source` says which tab, whether
//!   it is private, and whether the person asked for it (`trusted`).
//! - **The person's own, or ask first.** A download the engine started (the address bar, a
//!   reload), one from a link or button the person clicked (a gesture on the page within
//!   `popups::GESTURE_WINDOW_MS`), the first navigation of a window a click opened (only that
//!   one: a script that sends the window to a file later asks), and `download.startForTest` go
//!   ahead. Any other (a page's `location = …` to an attachment, on a
//!   timer) waits on `WebEvent::Dialog {kind: Download}` (the Task 4 desk, `dialog::Desk`) with
//!   WebKit's destination handler held. **Download** places it and lets that site download
//!   without asking for the run (per privacy, `Desk::download_allowed`); **Cancel**, a dropped
//!   dialog, or the view going answers nil (the download is cancelled): the handler is a
//!   `dialog::Once`, whose drop always answers.
//! - **The file.** `destination` (`domain::downloads`), in the downloads folder (made if missing;
//!   if it cannot be made: `DownloadStarted` then `DownloadFailed`), with a probe that counts a
//!   file there (`lstat`) *and* the path of every download of ours not over yet, so two at once
//!   never pick one name. The name is the server's own `Content-Disposition` name when it has
//!   one (WebKit's suggestion has `/` turned into `_`). A file that appears between the choice
//!   and WebKit's write is not overwritten: WebKit fails the download (`DownloadFailed`).
//! - **A pending view's download** (a window a click opened, not adopted yet) holds its events
//!   until the engine adopts the view (`adopted`), then sends them under its tab; a rejected
//!   view's downloads are cancelled (`view_rejected`), as are those of a view whose opener went
//!   or that waited too long (`Popups::drop_of`, `prune`).
//! - **Finish** sets `com.apple.quarantine` on the file when WebKit has not (`quarantine`), then
//!   `DownloadFinished`. **Fail** keeps the resume data if WebKit gave some
//!   (`DownloadFailed {resumable}`).
//! - **Pause** is `cancel:` with a resume-data handler: the data is kept in memory only; none is
//!   `DownloadFailed {resumable: false}`. A download whose response did not say the rest can be
//!   asked for later (`can_resume`: `Accept-Ranges: bytes` and an `ETag` or a `Last-Modified`, what
//!   WebKit needs to keep resume data) is `DownloadStarted {no_pause: true}`, and a pause of it is
//!   ignored: it keeps running, since `cancel:` would only end it. A cancel that comes before that handler wins (the data
//!   is not kept). **Resume** is `resumeDownloadFromResumeData:` on the tab's view, or a hidden
//!   view on the same data store when the tab is gone; the data is kept until WebKit hands the
//!   download back, so a pause in between keeps it. **Cancel** is `cancel:` with no handler, and
//!   the partial file is deleted (`remove_partial`: only the download's own path, directly in
//!   the folder, a regular file and not a link).
//! - An item that is over (finished, failed with no resume data, cancelled) is dropped, with its
//!   delegate, its data store and its resume data.
//! - **Progress, idle CPU at 0.** Only while `Effect::WatchDownloads {on: true}` holds *and* a
//!   download runs, an `NSTimer` of ours reads each running download's `NSProgress` twice a
//!   second (`POLL_SECONDS`) and sends `DownloadProgress` when its numbers changed. Otherwise
//!   there is no timer at all (`Watch::wants_timer`).
//!
//! Every WebKit callback here runs inside `wk::guard` (R5); every completion handler WebKit
//! gives is answered exactly once.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::CString;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use emblem_domain::{DialogKind, downloads, popups};
use emblem_engine::WebEvent;
use emblem_primitives::{DownloadId, SiteUrl, SurfaceId, TabId};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSProgressReporting, NSRunLoop, NSRunLoopCommonModes,
    NSString, NSTimer, NSURL, NSURLResponse,
};
use objc2_web_kit::{WKDownload, WKDownloadDelegate, WKWebView, WKWebsiteDataStore};

use crate::dialog::{Desk, Handler, Once};
use crate::wk;

/// How often the timer reads the progress, in seconds (2 Hz).
pub const POLL_SECONDS: f64 = 0.5;

/// At most this many events are held for one pending view's downloads.
const HELD_PER_VIEW: usize = 64;

/// At most this many live downloads web-wk holds for one view (running, or waiting on a question):
/// the next one is cancelled at once (`Downloads::adopt`), counted (`Downloads::refused`) and logged.
/// The desk keeps at most `dialog::MAX_PER_VIEW` (16) questions per view as well; without this, a
/// page that starts downloads by script-clicks for a few hundred milliseconds would hold one
/// `WKDownload` and one item for each. A paused or failed one is not live (it holds resume data in
/// memory and nothing runs): it does not count against these 16, so 16 interrupted downloads do not
/// make the person's own next click fail, but `MAX_KEPT_PER_VIEW` bounds them.
pub const MAX_HELD_PER_VIEW: usize = 16;

/// At most this many paused or failed-with-resume-data downloads web-wk keeps for one view; past it
/// the next download is cancelled like one over `MAX_HELD_PER_VIEW`. The person's Cancel and Clear
/// list free them.
pub const MAX_KEPT_PER_VIEW: usize = 64;

/// Whether a view has room for one more download, and if not, which limit it is at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Room {
    Yes,
    /// `MAX_HELD_PER_VIEW` live downloads.
    TooManyLive,
    /// `MAX_KEPT_PER_VIEW` paused or failed ones.
    TooManyKept,
}

/// Room for one more download in a view whose downloads are in `phases`: only the running ones (and
/// those waiting on a question, which are running as far as the item goes) count against 16; the
/// paused and failed ones against 64.
fn room_for_one_more(phases: impl IntoIterator<Item = Phase>) -> Room {
    let (mut live, mut kept) = (0_usize, 0_usize);
    for phase in phases {
        match phase {
            Phase::Running => live = live.saturating_add(1),
            Phase::Paused | Phase::Failed => kept = kept.saturating_add(1),
        }
    }
    if live >= MAX_HELD_PER_VIEW {
        Room::TooManyLive
    } else if kept >= MAX_KEPT_PER_VIEW {
        Room::TooManyKept
    } else {
        Room::Yes
    }
}

/// The extended attribute macOS reads to warn before a downloaded file is opened.
pub const QUARANTINE_XATTR: &str = "com.apple.quarantine";

/// Where downloads go and the first id to hand out; the app gives it to `WkEngine::new`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DownloadSetup {
    /// The downloads folder: `~/Downloads` in the real world, `<profile>/Downloads` in a test
    /// world (made if missing, at the first download).
    pub dir: PathBuf,
    /// One past the largest id the store has (`Downloads::next_id`).
    pub first_id: DownloadId,
}

/// Should the progress timer run? Only while the page watches and a download runs.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Watch {
    pub watching: bool,
    pub running: usize,
}

impl Watch {
    pub fn wants_timer(self) -> bool {
        self.watching && self.running > 0
    }
}

/// Where a download came from.
#[derive(Debug, Clone)]
pub(crate) struct Source {
    /// The view's tab; `None` for a pending view (its events wait for `adopted`).
    pub tab: Option<TabId>,
    /// The view's surface (the desk keeps a question under it; a pending view is found by it).
    pub surface: SurfaceId,
    /// The person asked for it (see the module docs): no question.
    pub trusted: bool,
    pub private: bool,
    /// The page that started it, which a question names.
    pub page: Option<SiteUrl>,
}

/// What a resume needs: the data, the tab, and the data store of the view it came from.
pub(crate) type ResumeFrom = (
    Retained<NSData>,
    Option<TabId>,
    Option<Retained<WKWebsiteDataStore>>,
);

/// What a download is doing, as web-wk knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    /// Paused by the engine: the failure WebKit may report for its cancel is ours.
    Paused,
    /// Failed, with resume data kept for `ResumeDownload`.
    Failed,
}

/// The ids among `owners` (each download's id and the data store of the view it came from, if it
/// had one) whose store `is_it`: the downloads that belong to one store (P5: a deleted space's
/// store is erased, and a download holds its store, so those go with it). Pure, so the decision is
/// unit tested with plain values; `Downloads::cancel_for_store` says "is it" by object identity.
fn belonging<S>(
    owners: impl IntoIterator<Item = (DownloadId, Option<S>)>,
    is_it: impl Fn(&S) -> bool,
) -> Vec<DownloadId> {
    owners
        .into_iter()
        .filter(|(_, store)| store.as_ref().is_some_and(&is_it))
        .map(|(id, _)| id)
        .collect()
}

/// The next id after a seed: the seed raises it and never lowers it (`Downloads::seed`).
fn seeded(current: u64, seed: u64) -> u64 {
    current.max(seed)
}

/// One download.
struct Item {
    source: Source,
    download: Option<Retained<WKDownload>>,
    delegate: Retained<DownloadDelegate>,
    /// Where it goes, once decided.
    path: Option<PathBuf>,
    /// Memory only.
    resume: Option<Retained<NSData>>,
    /// A resume was asked and WebKit has not handed the download back yet.
    resuming: bool,
    /// The data store of the view it came from, for a resume after its tab is gone.
    store: Option<Retained<WKWebsiteDataStore>>,
    /// A hidden view that resumed it (its tab was gone), kept until it is over.
    helper: Option<Retained<WKWebView>>,
    /// The progress sent last.
    last: Option<(u64, Option<u64>)>,
    phase: Phase,
    /// Its response did not say the rest can be asked for later (`can_resume`): never paused.
    no_pause: bool,
}

impl Item {
    fn pending(&self) -> bool {
        self.source.tab.is_none()
    }
}

/// Every download of the engine (see the module docs).
pub(crate) struct Downloads {
    mtm: MainThreadMarker,
    setup: DownloadSetup,
    events: crate::Events,
    desk: Weak<Desk>,
    next: Cell<u64>,
    items: RefCell<BTreeMap<DownloadId, Item>>,
    /// Events of downloads whose view is pending, by its surface, sent under its tab when it is
    /// adopted (`adopted`): they outlive a download that is over before then. At most
    /// `HELD_PER_VIEW` per view; a newer progress replaces the one held.
    held: RefCell<Vec<(SurfaceId, WebEvent)>>,
    watching: Cell<bool>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    polls: Cell<u64>,
    /// How many finished files got their quarantine attribute from us (WebKit had not set it).
    quarantined: Cell<u64>,
    /// How many downloads `adopt` cancelled because their view already had `MAX_PER_VIEW`.
    refused: Cell<u64>,
    me: RefCell<Weak<Downloads>>,
}

impl Downloads {
    pub(crate) fn new(
        mtm: MainThreadMarker,
        setup: DownloadSetup,
        events: crate::Events,
        desk: Weak<Desk>,
    ) -> Rc<Downloads> {
        let first = setup.first_id.0.max(1);
        let this = Rc::new(Downloads {
            mtm,
            setup,
            events,
            desk,
            next: Cell::new(first),
            items: RefCell::new(BTreeMap::new()),
            held: RefCell::new(Vec::new()),
            watching: Cell::new(false),
            timer: RefCell::new(None),
            polls: Cell::new(0),
            quarantined: Cell::new(0),
            refused: Cell::new(0),
            me: RefCell::new(Weak::new()),
        });
        if let Ok(mut me) = this.me.try_borrow_mut() {
            *me = Rc::downgrade(&this);
        }
        this
    }

    fn weak(&self) -> Weak<Downloads> {
        self.me.try_borrow().map(|w| w.clone()).unwrap_or_default()
    }

    /// Sends `e` about `id`, or holds it while the item's view is pending.
    fn emit(&self, id: DownloadId, e: WebEvent) {
        let pending = self.items.try_borrow().ok().and_then(|items| {
            items
                .get(&id)
                .filter(|i| i.pending())
                .map(|i| i.source.surface)
        });
        let Some(surface) = pending else {
            (self.events)(e);
            return;
        };
        if let Ok(mut held) = self.held.try_borrow_mut() {
            if matches!(e, WebEvent::DownloadProgress { .. }) {
                held.retain(|(s, h)| {
                    !(*s == surface
                        && matches!(h, WebEvent::DownloadProgress { id: i, .. } if *i == id))
                });
            }
            if held.iter().filter(|(s, _)| *s == surface).count() < HELD_PER_VIEW {
                held.push((surface, e));
            }
        }
    }

    /// Drops item `id` (it is over).
    fn drop_item(&self, id: DownloadId) {
        let gone = self
            .items
            .try_borrow_mut()
            .ok()
            .and_then(|mut i| i.remove(&id));
        drop(gone);
        self.update_timer();
    }

    /// `download` is ours now (`source` says from where): an id and our delegate.
    pub(crate) fn adopt(&self, download: &WKDownload, source: Source) {
        // A view that holds its share already gets no more: cancelled before it has an id, a
        // delegate or an item, and counted.
        let room = self.items.try_borrow().map_or(Room::Yes, |items| {
            room_for_one_more(
                items
                    .values()
                    .filter(|i| i.source.surface == source.surface)
                    .map(|i| i.phase),
            )
        });
        if room != Room::Yes {
            // SAFETY: a live download on the main thread; nil handler.
            unsafe { download.cancel(None) };
            let refused = self.refused.get().saturating_add(1);
            self.refused.set(refused);
            // One line the first time and every hundredth, so a page that asks in a loop cannot fill
            // the log. No event: a download that was never adopted has no row in the list to fail,
            // and the person's notices answer commands, not web events.
            if refused == 1 || refused.is_multiple_of(100) {
                let limit = match room {
                    Room::TooManyKept => format!("{MAX_KEPT_PER_VIEW} paused or interrupted"),
                    _ => format!("{MAX_HELD_PER_VIEW} running"),
                };
                wk::report(&format!(
                    "a view already has {limit} downloads: another was cancelled ({refused} refused so far)"
                ));
            }
            return;
        }
        let id = DownloadId(self.next.get());
        self.next.set(id.0.saturating_add(1));
        let delegate = DownloadDelegate::new(self.mtm, id, self.weak());
        // SAFETY: a setter (weak property) and property reads of a live download on the main
        // thread; `delegate` is kept in the item as long as the download.
        let store = unsafe {
            download.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
            download
                .webView()
                .map(|web| web.configuration().websiteDataStore())
        };
        if let Ok(mut items) = self.items.try_borrow_mut() {
            items.insert(
                id,
                Item {
                    source,
                    download: Some(download.retain()),
                    delegate,
                    path: None,
                    resume: None,
                    resuming: false,
                    store,
                    helper: None,
                    last: None,
                    phase: Phase::Running,
                    no_pause: false,
                },
            );
        }
        self.update_timer();
    }

    /// The next id to hand out is at least `next` (`WebEngine::seed_download_ids`): a profile's
    /// state was installed and it has downloads with ids this run did not make. Never lowered.
    pub(crate) fn seed(&self, next: u64) {
        self.next.set(seeded(self.next.get(), next));
    }

    /// Cancels every download that came from a view of `store` (an `EraseStore`: the space is
    /// gone, and a download holds its store and would finish into a deleted space). Each is told to
    /// the engine as a failure that cannot resume (its row is in the list), its partial file goes
    /// like a cancel's, and its item (with the store it held) is dropped. Answers how many.
    pub(crate) fn cancel_for_store(&self, store: &WKWebsiteDataStore) -> usize {
        let ids = self
            .items
            .try_borrow()
            .map(|items| {
                belonging(
                    items.iter().map(|(id, item)| (*id, item.store.as_deref())),
                    |held| std::ptr::eq(*held, store),
                )
            })
            .unwrap_or_default();
        for id in &ids {
            // Before the cancel drops the item: a pending view's item holds its events.
            self.emit(
                *id,
                WebEvent::DownloadFailed {
                    id: *id,
                    resumable: false,
                },
            );
            self.cancel(*id);
        }
        if !ids.is_empty() {
            wk::report(&format!(
                "{} download(s) cancelled: their data store was erased",
                ids.len()
            ));
        }
        ids.len()
    }

    /// The pending view `surface` became `tab`'s: its downloads' held events go out under it.
    pub(crate) fn adopted(&self, surface: SurfaceId, tab: TabId) {
        if let Ok(mut items) = self.items.try_borrow_mut() {
            for item in items.values_mut() {
                if item.pending() && item.source.surface == surface {
                    item.source.tab = Some(tab);
                }
            }
        }
        let out: Vec<WebEvent> = match self.held.try_borrow_mut() {
            Ok(mut held) => {
                let (mine, rest): (Vec<_>, Vec<_>) =
                    held.drain(..).partition(|(s, _)| *s == surface);
                *held = rest;
                mine.into_iter()
                    .map(|(_, e)| crate::delegates::retarget(e, tab))
                    .collect()
            }
            Err(_) => Vec::new(),
        };
        for e in out {
            (self.events)(e);
        }
    }

    /// The pending view `surface` will never be adopted (the engine rejected it, its opener went,
    /// or it waited past `PENDING_TTL`: `Popups::drop_where`): its downloads stop and the events
    /// held for it are dropped.
    pub(crate) fn view_rejected(&self, surface: SurfaceId) {
        let ids: Vec<DownloadId> = self
            .items
            .try_borrow()
            .map(|items| {
                items
                    .iter()
                    .filter(|(_, i)| i.pending() && i.source.surface == surface)
                    .map(|(id, _)| *id)
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            self.cancel(id);
        }
        if let Ok(mut held) = self.held.try_borrow_mut() {
            held.retain(|(s, _)| *s != surface);
        }
    }

    /// WebKit asks where download `id` goes (`name`: the server's or WebKit's name). Answers
    /// `once` now (the person's own, or a site let through), or holds it on the desk behind a
    /// question (see the module docs). A resumed download keeps its path.
    fn decide(
        &self,
        id: DownloadId,
        name: String,
        url: Option<SiteUrl>,
        no_pause: bool,
        mut once: Once,
    ) {
        let Some((source, path)) = self.items.try_borrow_mut().ok().and_then(|mut items| {
            let item = items.get_mut(&id)?;
            // The first response says it; a resumed download's keeps what the first said.
            if item.path.is_none() {
                item.no_pause = no_pause;
            }
            Some((item.source.clone(), item.path.clone()))
        }) else {
            return; // not ours: `once` answers nil on drop
        };
        if let Some(path) = path {
            once.set_place(Box::new(move || file_url(&path)));
            once.answer(&emblem_domain::DialogAnswer::Accept);
            return;
        }
        let me = self.weak();
        let place_name = name.clone();
        let place_url = url.clone();
        once.set_place(Box::new(move || {
            me.upgrade()
                .and_then(|me| me.place(id, &place_name, place_url))
                .as_deref()
                .and_then(file_url)
        }));
        let origin = source.page.clone().or_else(|| url.clone());
        let site = origin
            .as_ref()
            .and_then(|u| popups::site_of(u).or_else(|| u.host_str().map(str::to_owned)))
            .unwrap_or_default();
        let desk = self.desk.upgrade();
        let allowed = desk
            .as_ref()
            .is_some_and(|d| d.download_allowed(source.private, &site));
        if source.trusted || allowed {
            once.answer(&emblem_domain::DialogAnswer::Accept);
            return;
        }
        let (Some(desk), Some(tab), Some(origin)) = (desk, source.tab, origin) else {
            return; // nothing to ask with: `once` answers nil on drop
        };
        let kind = DialogKind::Download {
            site: site.clone(),
            name: downloads::sanitize(&name),
        };
        if let Some(dialog) = desk.hold_download(source.surface, once, (source.private, site)) {
            (self.events)(WebEvent::Dialog {
                tab,
                id: dialog,
                kind,
                origin,
            });
        }
    }

    /// Picks download `id`'s file (see the module docs) and sends `DownloadStarted`. `None` when
    /// the folder cannot be made (`DownloadStarted`, then `DownloadFailed`), or it is not ours.
    fn place(&self, id: DownloadId, suggested: &str, url: Option<SiteUrl>) -> Option<PathBuf> {
        let (tab, no_pause) = {
            let items = self.items.try_borrow().ok()?;
            let item = items.get(&id)?;
            (
                item.source.tab.unwrap_or(crate::delegates::NO_TAB),
                item.no_pause,
            )
        };
        let dir = &self.setup.dir;
        let started = |path: &Path| WebEvent::DownloadStarted {
            tab,
            id,
            url: url.clone(),
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path: path.to_string_lossy().into_owned(),
            no_pause,
        };
        if std::fs::create_dir_all(dir).is_err() {
            let would_be = dir.join(downloads::sanitize(suggested));
            self.emit(id, started(&would_be));
            self.emit(
                id,
                WebEvent::DownloadFailed {
                    id,
                    resumable: false,
                },
            );
            self.drop_item(id);
            return None;
        }
        let path = {
            let mut items = self.items.try_borrow_mut().ok()?;
            let taken: Vec<PathBuf> = items.values().filter_map(|i| i.path.clone()).collect();
            let path = downloads::destination(dir, suggested, |p| {
                p.symlink_metadata().is_ok() || taken.iter().any(|t| t == p)
            });
            items.get_mut(&id)?.path = Some(path.clone());
            path
        };
        self.emit(id, started(&path));
        Some(path)
    }

    fn finished(&self, id: DownloadId) {
        self.send_progress(id);
        let path = self
            .items
            .try_borrow()
            .ok()
            .and_then(|items| items.get(&id).map(|i| i.path.clone()));
        let Some(path) = path else {
            return;
        };
        if let Some(path) = path
            && quarantine(&path)
        {
            self.quarantined
                .set(self.quarantined.get().saturating_add(1));
        }
        self.emit(id, WebEvent::DownloadFinished { id });
        self.drop_item(id);
    }

    fn failed(&self, id: DownloadId, resume: Option<Retained<NSData>>) {
        let phase = self
            .items
            .try_borrow()
            .ok()
            .and_then(|items| items.get(&id).map(|i| i.phase));
        // A pause of ours: the pause's own handler reports it.
        if phase != Some(Phase::Running) {
            return;
        }
        let resumable = resume.is_some();
        if let Ok(mut items) = self.items.try_borrow_mut()
            && let Some(item) = items.get_mut(&id)
        {
            item.phase = Phase::Failed;
            item.download = None;
            item.helper = None;
            item.resume = resume;
        }
        self.emit(id, WebEvent::DownloadFailed { id, resumable });
        if resumable {
            self.update_timer();
        } else {
            self.drop_item(id);
        }
    }

    /// `PauseDownload`: cancel with a resume-data handler (see the module docs).
    pub(crate) fn pause(&self, id: DownloadId) {
        let download = {
            let Ok(mut items) = self.items.try_borrow_mut() else {
                return;
            };
            let Some(item) = items.get_mut(&id).filter(|i| i.phase == Phase::Running) else {
                return;
            };
            // Its server cannot send the rest later: `cancel:` would keep no resume data and only
            // end it. It keeps running (the engine offers no Pause for it either).
            if !may_pause(item.no_pause) {
                return;
            }
            item.phase = Phase::Paused;
            // A resume in flight: its data stays, and the download it brings back is paused
            // when it comes (`reattach`).
            if item.resuming {
                return;
            }
            item.download.take()
        };
        match download {
            Some(download) => self.cancel_keeping_data(id, &download),
            None => {
                self.emit(
                    id,
                    WebEvent::DownloadFailed {
                        id,
                        resumable: false,
                    },
                );
                self.drop_item(id);
            }
        }
    }

    /// `cancel:` with a handler that keeps the resume data for `id` (a pause).
    fn cancel_keeping_data(&self, id: DownloadId, download: &WKDownload) {
        let me = self.weak();
        let done = RcBlock::new(move |data: *mut NSData| {
            wk::guard(|| {
                // SAFETY: WebKit passes resume data or nil, alive for the call.
                let data = unsafe { Retained::retain(data) };
                if let Some(me) = me.upgrade() {
                    me.paused(id, data);
                }
            })
        });
        // SAFETY: a live download on the main thread; WebKit copies the handler and calls it
        // once.
        unsafe { download.cancel(Some(&done)) };
        self.update_timer();
    }

    /// The pause's handler: the data is kept, unless the download was cancelled (or resumed)
    /// since; none at all is a failure that cannot resume.
    fn paused(&self, id: DownloadId, data: Option<Retained<NSData>>) {
        let still_paused = self
            .items
            .try_borrow()
            .is_ok_and(|items| items.get(&id).is_some_and(|i| i.phase == Phase::Paused));
        if !still_paused {
            return;
        }
        match data {
            Some(data) => {
                if let Ok(mut items) = self.items.try_borrow_mut()
                    && let Some(item) = items.get_mut(&id)
                {
                    item.resume = Some(data);
                    item.helper = None;
                }
            }
            None => {
                self.emit(
                    id,
                    WebEvent::DownloadFailed {
                        id,
                        resumable: false,
                    },
                );
                self.drop_item(id);
            }
        }
    }

    /// What `ResumeDownload` needs: the resume data (kept until WebKit hands the download back),
    /// the tab and its data store. `None` (and `DownloadFailed {resumable: false}`) when there is
    /// no resume data.
    pub(crate) fn resume_data(&self, id: DownloadId) -> Option<ResumeFrom> {
        let found = self.items.try_borrow().ok().and_then(|items| {
            let item = items.get(&id)?;
            let data = item.resume.clone()?;
            Some((data, item.source.tab, item.store.clone()))
        });
        if found.is_none() {
            self.emit(
                id,
                WebEvent::DownloadFailed {
                    id,
                    resumable: false,
                },
            );
            self.drop_item(id);
        }
        found
    }

    /// Resumes `id` from `data` in `web` (`helper`: a hidden view of ours, kept until it is
    /// over).
    pub(crate) fn resume_in(
        &self,
        id: DownloadId,
        web: &WKWebView,
        data: &NSData,
        helper: Option<Retained<WKWebView>>,
    ) {
        if let Ok(mut items) = self.items.try_borrow_mut()
            && let Some(item) = items.get_mut(&id)
        {
            item.phase = Phase::Running;
            item.resuming = true;
            item.helper = helper;
        }
        let me = self.weak();
        let done = RcBlock::new(move |download: NonNull<WKDownload>| {
            wk::guard(|| {
                let Some(me) = me.upgrade() else {
                    return;
                };
                // SAFETY: WebKit passes a live download, alive for the call.
                let download = unsafe { download.as_ref() };
                me.reattach(id, download);
            })
        });
        // SAFETY: a live view and resume data on the main thread; WebKit copies the handler and
        // calls it once.
        unsafe { web.resumeDownloadFromResumeData_completionHandler(data, &done) };
    }

    /// A resumed `download` is `id` again: our delegate, our item. Paused or cancelled while
    /// it came back: it is paused again, or stopped.
    fn reattach(&self, id: DownloadId, download: &WKDownload) {
        let phase = {
            let Ok(mut items) = self.items.try_borrow_mut() else {
                return;
            };
            let Some(item) = items.get_mut(&id) else {
                drop(items);
                // Cancelled while it came back.
                // SAFETY: a live download on the main thread; nil handler.
                unsafe { download.cancel(None) };
                return;
            };
            // SAFETY: a setter (weak property) of a live download on the main thread; the
            // delegate lives in the item.
            unsafe { download.setDelegate(Some(ProtocolObject::from_ref(&*item.delegate))) };
            item.resuming = false;
            if item.phase == Phase::Running {
                item.resume = None;
                item.download = Some(download.retain());
            }
            item.phase
        };
        if phase == Phase::Paused {
            // Paused while it came back: the resume data it was asked with is still ours and
            // stays the one to go on from. This download is stopped with a handler (so WebKit
            // keeps the partial file) whose data is not taken: measured, the data of a download
            // stopped this soon does not match its file (the next resume lost 64 KiB).
            let keep = RcBlock::new(|_data: *mut NSData| wk::guard(|| ()));
            // SAFETY: a live download on the main thread; WebKit copies the handler and calls it
            // once.
            unsafe { download.cancel(Some(&keep)) };
        }
        self.update_timer();
    }

    /// `CancelDownload`: stopped for good, the resume data dropped, the partial file deleted
    /// (a live or paused one's), and the item dropped.
    pub(crate) fn cancel(&self, id: DownloadId) {
        let Some(item) = self
            .items
            .try_borrow_mut()
            .ok()
            .and_then(|mut i| i.remove(&id))
        else {
            return;
        };
        if let Some(download) = &item.download {
            // SAFETY: a live download on the main thread; nil handler.
            unsafe { download.cancel(None) };
        }
        if matches!(item.phase, Phase::Running | Phase::Paused)
            && let Some(path) = &item.path
        {
            remove_partial(&self.setup.dir, path);
        }
        drop(item);
        self.update_timer();
    }

    /// `WatchDownloads {on}`.
    pub(crate) fn watch(&self, on: bool) {
        self.watching.set(on);
        self.update_timer();
    }

    fn watch_state(&self) -> Watch {
        let running = self.items.try_borrow().map_or(0, |items| {
            items
                .values()
                .filter(|i| i.phase == Phase::Running && i.download.is_some())
                .count()
        });
        Watch {
            watching: self.watching.get(),
            running,
        }
    }

    /// Starts or stops the progress timer as `Watch::wants_timer` says.
    fn update_timer(&self) {
        let wants = self.watch_state().wants_timer();
        let Ok(mut timer) = self.timer.try_borrow_mut() else {
            return;
        };
        match (wants, timer.is_some()) {
            (true, false) => {
                let me = self.weak();
                let tick = RcBlock::new(move |_t: NonNull<NSTimer>| {
                    wk::guard(|| {
                        if let Some(me) = me.upgrade() {
                            me.poll();
                        }
                    })
                });
                // SAFETY: the timer is made and added on the main thread's run loop, so its
                // block (which holds a weak reference only) is called on the main thread.
                let t = unsafe {
                    let t = NSTimer::timerWithTimeInterval_repeats_block(POLL_SECONDS, true, &tick);
                    NSRunLoop::mainRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
                    t
                };
                *timer = Some(t);
            }
            (false, true) => {
                if let Some(t) = timer.take() {
                    t.invalidate();
                }
            }
            _ => {}
        }
    }

    /// One timer tick: the progress of every running download.
    fn poll(&self) {
        self.polls.set(self.polls.get().saturating_add(1));
        let ids: Vec<DownloadId> = self
            .items
            .try_borrow()
            .map(|items| {
                items
                    .iter()
                    .filter(|(_, i)| i.phase == Phase::Running)
                    .map(|(id, _)| *id)
                    .collect()
            })
            .unwrap_or_default();
        for id in ids {
            self.send_progress(id);
        }
        self.update_timer();
    }

    /// `DownloadProgress` for `id` when its numbers changed since the last one sent.
    fn send_progress(&self, id: DownloadId) {
        let numbers = {
            let Ok(mut items) = self.items.try_borrow_mut() else {
                return;
            };
            let Some(item) = items.get_mut(&id) else {
                return;
            };
            let Some(download) = &item.download else {
                return;
            };
            let progress = download.progress();
            let done = u64::try_from(progress.completedUnitCount()).unwrap_or(0);
            let total = u64::try_from(progress.totalUnitCount())
                .ok()
                .filter(|t| *t > 0);
            if item.last == Some((done, total)) || (done == 0 && total.is_none()) {
                return;
            }
            item.last = Some((done, total));
            (done, total)
        };
        self.emit(
            id,
            WebEvent::DownloadProgress {
                id,
                done: numbers.0,
                total: numbers.1,
            },
        );
    }

    /// Is the progress timer running? (Tests and diagnostics.)
    pub(crate) fn polling(&self) -> bool {
        self.timer.try_borrow().is_ok_and(|t| t.is_some())
    }

    /// How many timer ticks there were. (Tests and diagnostics.)
    pub(crate) fn polls(&self) -> u64 {
        self.polls.get()
    }

    /// How many downloads web-wk still holds (running, paused, failed with resume data, or
    /// waiting on a question). (Tests and diagnostics.)
    pub(crate) fn held(&self) -> usize {
        self.items.try_borrow().map_or(0, |i| i.len())
    }

    /// How many downloads `adopt` cancelled for the cap per view. (Tests and diagnostics.)
    pub(crate) fn refused(&self) -> u64 {
        self.refused.get()
    }

    /// How many finished files got their quarantine attribute from us. (Tests and diagnostics.)
    pub(crate) fn quarantined(&self) -> u64 {
        self.quarantined.get()
    }

    /// The downloads folder.
    pub(crate) fn dir(&self) -> &Path {
        &self.setup.dir
    }
}

impl Drop for Downloads {
    fn drop(&mut self) {
        if let Ok(mut timer) = self.timer.try_borrow_mut()
            && let Some(t) = timer.take()
        {
            t.invalidate();
        }
    }
}

/// `path` as a file URL.
fn file_url(path: &Path) -> Option<Retained<NSURL>> {
    path.to_str()
        .map(|p| NSURL::fileURLWithPath(&NSString::from_str(p)))
}

/// Deletes a cancelled download's partial file: only `path` itself, only when it is directly in
/// `dir` (`downloads::is_direct_child`) and a regular file (`lstat`: a link is never followed or
/// removed). `true` when it was removed.
pub fn remove_partial(dir: &Path, path: &Path) -> bool {
    downloads::is_direct_child(dir, path)
        && path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
        && std::fs::remove_file(path).is_ok()
}

/// Sets `com.apple.quarantine` on the finished file at `path` when it has none, in the standard
/// form `0081;<hex unix time>;Emblem;<UUID>` (`0081`: downloaded, the user is warned before it
/// first opens). The link itself, never what it points to (`XATTR_NOFOLLOW`). `true` when this
/// set it.
pub fn quarantine(path: &Path) -> bool {
    let (Some(text), Ok(name)) = (path.to_str(), CString::new(QUARANTINE_XATTR)) else {
        return false;
    };
    let Ok(cpath) = CString::new(text) else {
        return false;
    };
    // SAFETY: two valid NUL-terminated strings; a null buffer of size 0 only asks the size.
    let present = unsafe {
        libc::getxattr(
            cpath.as_ptr(),
            name.as_ptr(),
            std::ptr::null_mut(),
            0,
            0,
            libc::XATTR_NOFOLLOW,
        )
    } >= 0;
    if present {
        return false;
    }
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let value = format!("0081;{now:08x};Emblem;{}", random_uuid());
    // SAFETY: valid NUL-terminated path and name; `value` lives across the call and its length
    // is the one given.
    let set = unsafe {
        libc::setxattr(
            cpath.as_ptr(),
            name.as_ptr(),
            value.as_ptr().cast(),
            value.len(),
            0,
            libc::XATTR_NOFOLLOW,
        )
    };
    set == 0
}

/// A random (version 4) UUID in upper case, as the quarantine attribute writes it.
fn random_uuid() -> String {
    let mut b = [0_u8; 16];
    // SAFETY: `b` is a valid buffer of exactly the length given.
    unsafe { libc::arc4random_buf(b.as_mut_ptr().cast(), b.len()) };
    b[6] = (b[6] & 0x0f) | 0x40;
    b[8] = (b[8] & 0x3f) | 0x80;
    let hex: String = b.iter().map(|x| format!("{x:02X}")).collect();
    format!(
        "{}-{}-{}-{}-{}",
        &hex[0..8],
        &hex[8..12],
        &hex[12..16],
        &hex[16..20],
        &hex[20..32]
    )
}

/// The URL a download came from, if it is a `SiteUrl`.
fn url_of(download: &WKDownload) -> Option<SiteUrl> {
    // SAFETY: property reads of a live download on the main thread.
    let text = unsafe { download.originalRequest() }
        .and_then(|r| r.URL())
        .and_then(|u| u.absoluteString())?;
    // Over 2 MiB: not copied (the policy cancels such a navigation, so only a redirect or a script
    // could get here).
    SiteUrl::parse(&crate::text::url_text(&text).ok()?).ok()
}

pub(crate) struct DelegateIvars {
    id: DownloadId,
    downloads: Weak<Downloads>,
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; the ivars are plain Rust
    // data, only touched on the main thread (`MainThreadOnly`). The protocol methods below have
    // the exact signatures WebKit declares.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkDownloadDelegate"]
    #[ivars = DelegateIvars]
    pub(crate) struct DownloadDelegate;

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for DownloadDelegate {}

    // SAFETY: every method matches `WKDownloadDelegate`'s declaration (objc2-web-kit's).
    unsafe impl WKDownloadDelegate for DownloadDelegate {
        // SAFETY: `- download:decideDestinationUsingResponse:suggestedFilename:completionHandler:`.
        #[unsafe(method(download:decideDestinationUsingResponse:suggestedFilename:completionHandler:))]
        fn decide_destination(
            &self,
            download: &WKDownload,
            response: &NSURLResponse,
            suggested: &NSString,
            handler: &block2::DynBlock<dyn Fn(*mut NSURL)>,
        ) {
            // Copied first: whatever happens after, the `Once`'s drop answers WebKit nil, once.
            let once = Once::new(Handler::Download {
                done: handler.copy(),
                place: None,
            });
            wk::guard(|| {
                let Some(downloads) = self.ivars().downloads.upgrade() else {
                    return;
                };
                // The server's own name first: WebKit's suggestion has `/` turned into `_`.
                let name = response
                    .downcast_ref::<NSHTTPURLResponse>()
                    .and_then(|h| {
                        h.valueForHTTPHeaderField(&NSString::from_str("Content-Disposition"))
                    })
                    .and_then(|d| crate::text::text_of(&d, crate::text::MAX_DISPOSITION_UNITS))
                    .and_then(|d| downloads::disposition_filename(&d))
                    // Over the cap: no name, and `sanitize` gives the fallback one.
                    .or_else(|| crate::text::text_of(suggested, crate::text::MAX_SUGGESTED_UNITS))
                    .unwrap_or_default();
                let no_pause = !resumable_response(response);
                downloads.decide(self.ivars().id, name, url_of(download), no_pause, once);
            });
        }

        // SAFETY: `- downloadDidFinish:`.
        #[unsafe(method(downloadDidFinish:))]
        fn did_finish(&self, _download: &WKDownload) {
            wk::guard(|| {
                if let Some(downloads) = self.ivars().downloads.upgrade() {
                    downloads.finished(self.ivars().id);
                }
            });
        }

        // SAFETY: `- download:didFailWithError:resumeData:`.
        #[unsafe(method(download:didFailWithError:resumeData:))]
        fn did_fail(&self, _download: &WKDownload, _error: &NSError, resume: Option<&NSData>) {
            wk::guard(|| {
                if let Some(downloads) = self.ivars().downloads.upgrade() {
                    downloads.failed(self.ivars().id, resume.map(|d| d.retain()));
                }
            });
        }
    }
);

impl DownloadDelegate {
    fn new(mtm: MainThreadMarker, id: DownloadId, downloads: Weak<Downloads>) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(DelegateIvars { id, downloads });
        // SAFETY: NSObject's `init` on a freshly allocated delegate whose ivars are set.
        unsafe { msg_send![super(this), init] }
    }
}

/// The most of an `Accept-Ranges` header read, in UTF-16 units (a real one is `bytes`).
const MAX_ACCEPT_RANGES_UNITS: usize = 256;

/// Can a pause of a download keep resume data, by its response's headers? WebKit's download
/// (NSURLSession) keeps resume data only when the server takes byte ranges (`Accept-Ranges` names
/// `bytes`) and names the file's version (an `ETag` or a `Last-Modified`), so that the rest can be
/// asked for later and checked to be of the same file. Without them a pause (`cancel:` with a
/// resume-data handler) gets no data and the download is over: such a download is never paused.
pub(crate) fn can_resume(accept_ranges: Option<&str>, etag: bool, last_modified: bool) -> bool {
    let ranges = accept_ranges.is_some_and(|value| {
        value
            .split(',')
            .any(|unit| unit.trim().eq_ignore_ascii_case("bytes"))
    });
    ranges && (etag || last_modified)
}

/// May a running download be paused (`Downloads::pause`)? Not one whose server cannot send the
/// rest later (`no_pause`): its pause would only end it.
fn may_pause(no_pause: bool) -> bool {
    !no_pause
}

/// `can_resume` for a WebKit response: an HTTP one's headers; any other (a `data:`, a `blob:`)
/// cannot resume.
fn resumable_response(response: &NSURLResponse) -> bool {
    let Some(http) = response.downcast_ref::<NSHTTPURLResponse>() else {
        return false;
    };
    let header = |name: &str| http.valueForHTTPHeaderField(&NSString::from_str(name));
    let present = |name: &str| header(name).is_some_and(|v| v.length() > 0);
    let ranges =
        header("Accept-Ranges").and_then(|v| crate::text::text_of(&v, MAX_ACCEPT_RANGES_UNITS));
    can_resume(ranges.as_deref(), present("ETag"), present("Last-Modified"))
}

/// Does a response with this `Content-Disposition` ask to be saved (`attachment`, any case)?
pub(crate) fn is_attachment(disposition: Option<&str>) -> bool {
    disposition.is_some_and(|d| {
        d.split(';')
            .next()
            .is_some_and(|kind| kind.trim().eq_ignore_ascii_case("attachment"))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// P5: which downloads belong to a store. Stores are plain numbers here; the real test is
    /// object identity, checked live (`erase_cancels_the_downloads_of_the_store`).
    #[test]
    fn the_downloads_of_one_store_are_the_ones_whose_view_used_it() {
        let ids = |owners: Vec<(u64, Option<u8>)>, store: u8| {
            belonging(
                owners.into_iter().map(|(id, s)| (DownloadId(id), s)),
                |held| *held == store,
            )
        };
        let owners = vec![
            (1, Some(7)),
            (2, Some(8)),
            (3, None),
            (4, Some(7)),
            (5, Some(9)),
        ];
        assert_eq!(ids(owners.clone(), 7), [DownloadId(1), DownloadId(4)]);
        assert_eq!(ids(owners.clone(), 8), [DownloadId(2)]);
        assert_eq!(ids(owners.clone(), 6), [], "a store nobody used");
        assert_eq!(ids(vec![], 7), []);
        assert_eq!(ids(vec![(3, None)], 7), [], "no store known: never matched");
    }

    /// P5: a seed raises the next id and never lowers it.
    #[test]
    fn a_seed_raises_the_next_id_and_never_lowers_it() {
        assert_eq!(seeded(1, 500), 500);
        assert_eq!(seeded(500, 3), 500);
        assert_eq!(seeded(500, 500), 500);
        assert_eq!(seeded(7, 0), 7);
        assert_eq!(seeded(u64::MAX, 1), u64::MAX);
        assert_eq!(seeded(1, u64::MAX), u64::MAX);
    }

    /// F-2, and WA-11: a view has at most 16 downloads that are live (running, or waiting on a
    /// question: both are `Phase::Running`); the 17th is the one cancelled. A paused or failed one
    /// (resume data in memory, nothing running) is not counted against the 16, so a flaky network
    /// does not make the person's own click fail; they have a larger bound of their own.
    #[test]
    fn a_view_with_sixteen_live_downloads_has_no_room_for_a_seventeenth() {
        use Phase::{Failed, Paused, Running};
        assert_eq!((MAX_HELD_PER_VIEW, MAX_KEPT_PER_VIEW), (16, 64));
        let room = |live: usize, paused: usize, failed: usize| {
            room_for_one_more(
                std::iter::repeat_n(Running, live)
                    .chain(std::iter::repeat_n(Paused, paused))
                    .chain(std::iter::repeat_n(Failed, failed)),
            )
        };
        assert_eq!(room(0, 0, 0), Room::Yes);
        assert_eq!(room(15, 0, 0), Room::Yes);
        assert_eq!(room(16, 0, 0), Room::TooManyLive);
        assert_eq!(room(17, 0, 0), Room::TooManyLive);
        // 16 interrupted downloads with resume data (a flaky network): the next click is not refused.
        assert_eq!(room(0, 0, 16), Room::Yes);
        assert_eq!(room(3, 5, 30), Room::Yes);
        assert_eq!(room(15, 0, 40), Room::Yes);
        // The ones kept for a resume have a bound too: a page cannot pile them up for ever.
        assert_eq!(room(0, 0, 63), Room::Yes);
        assert_eq!(room(0, 30, 34), Room::TooManyKept);
        assert_eq!(room(0, 0, 64), Room::TooManyKept);
        assert_eq!(room(16, 0, 64), Room::TooManyLive);
        // The counting is by phase, not by how many items there are.
        assert_eq!(room_for_one_more(std::iter::empty()), Room::Yes);
    }

    /// QA 0.1.0 (downloads 1): a download is paused only when WebKit can keep resume data for it:
    /// the server takes byte ranges and names the file's version. Any other is never stopped for a
    /// pause (it would only end it).
    #[test]
    fn only_a_server_that_takes_ranges_and_names_a_version_can_resume() {
        assert!(can_resume(Some("bytes"), true, false));
        assert!(can_resume(Some("bytes"), false, true));
        assert!(can_resume(Some(" Bytes "), true, true));
        assert!(can_resume(Some("none, bytes"), true, false));
        // No ranges (the QA's slow server sends neither header), or ranges with no version.
        assert!(!can_resume(None, false, false));
        assert!(!can_resume(None, true, true));
        assert!(!can_resume(Some("none"), true, true));
        assert!(!can_resume(Some(""), true, true));
        assert!(!can_resume(Some("bytesx"), true, true));
        assert!(!can_resume(Some("bytes"), false, false));
        // The item's flag is what `pause` reads.
        assert!(may_pause(false));
        assert!(!may_pause(true));
    }

    #[test]
    fn no_timer_when_idle() {
        // The timer runs only while the page watches and a download runs.
        let cases = [
            (false, 0, false),
            (false, 3, false),
            (true, 0, false),
            (true, 1, true),
        ];
        for (watching, running, want) in cases {
            let w = Watch { watching, running };
            assert_eq!(w.wants_timer(), want, "{w:?}");
        }
    }

    #[test]
    fn attachment_dispositions() {
        for yes in [
            "attachment",
            "attachment; filename=\"x.bin\"",
            "ATTACHMENT;filename=x",
            "  attachment ; filename*=UTF-8''x",
        ] {
            assert!(is_attachment(Some(yes)), "{yes}");
        }
        for no in [
            "inline",
            "inline; filename=attachment.bin",
            "",
            "attachments",
        ] {
            assert!(!is_attachment(Some(no)), "{no}");
        }
        assert!(!is_attachment(None));
    }

    #[test]
    fn only_the_downloads_own_regular_file_is_removed() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("Downloads");
        std::fs::create_dir_all(&dir).unwrap();
        let outside = tmp.path().join("keep.txt");
        std::fs::write(&outside, b"keep").unwrap();
        // A link in the folder to a file outside it: never followed, never removed.
        let link = dir.join("link.bin");
        std::os::unix::fs::symlink(&outside, &link).unwrap();
        assert!(!remove_partial(&dir, &link));
        assert!(link.symlink_metadata().is_ok() && outside.exists());
        // Outside the folder, `..`, the folder itself, a folder in it: never.
        assert!(!remove_partial(&dir, &outside));
        assert!(!remove_partial(&dir, &dir.join("..").join("keep.txt")));
        assert!(!remove_partial(&dir, &dir));
        std::fs::create_dir(dir.join("sub")).unwrap();
        assert!(!remove_partial(&dir, &dir.join("sub")));
        assert!(outside.exists());
        // Its own partial file: removed.
        let partial = dir.join("x.bin");
        std::fs::write(&partial, b"part").unwrap();
        assert!(remove_partial(&dir, &partial));
        assert!(!partial.exists());
    }

    #[test]
    fn quarantine_is_set_once_in_the_standard_form() {
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("q.bin");
        std::fs::write(&file, b"x").unwrap();
        assert!(quarantine(&file), "set on a file that has none");
        assert!(!quarantine(&file), "never twice");
        let out = std::process::Command::new("/usr/bin/xattr")
            .args(["-p", QUARANTINE_XATTR])
            .arg(&file)
            .output()
            .unwrap();
        let value = String::from_utf8_lossy(&out.stdout);
        let parts: Vec<&str> = value.trim().split(';').collect();
        assert_eq!(parts.len(), 4, "{value}");
        assert_eq!(parts[0], "0081");
        assert_eq!(parts[2], "Emblem");
        assert_eq!(parts[3].len(), 36);
    }
}
