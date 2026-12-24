//! Downloads on WebView2 (P7 W4, #24, mirrors `emblem-web-wk::download` and
//! `emblem_domain::downloads`).
//!
//! - **Origin of downloads:** `ICoreWebView2_4::add_DownloadStarting` catches every download
//!   (attachment, `<a download>`, unhandled MIME, or `Effect::StartDownload` in test worlds).
//!   `SetHandled(true)` suppresses Edge's built-in download bubble so Emblem owns the UI.
//! - **Trusted vs confirmation dialog:** a download started by `Effect::StartDownload`, by an
//!   engine `Navigate`/`Reload` (including redirects), by a Chromium user-initiated navigation,
//!   by a recent gesture (`Effect::GestureForTest`), by the first navigation of a newly opened
//!   popup window, or from a site already accepted for this privacy mode (`Desk::download_allowed`)
//!   proceeds immediately. Any other download takes an `ICoreWebView2Deferral`, holds it on
//!   [`Desk`] behind `WebEvent::Dialog { kind: DialogKind::Download }`, and either saves on
//!   **Download** or cancels cleanly on **Cancel** / navigation / crash / teardown.
//! - **Destination path:** chosen synchronously with `emblem_domain::downloads::destination`
//!   against both the filesystem (`symlink_metadata`) and every active download's reserved path,
//!   using `Content-Disposition` filename first (preserving server intent before Chromium rewrites
//!   it), then WebView2's `ResultFilePath` basename, then `FALLBACK_NAME`.
//! - **Event-driven progress (0% idle CPU):** attaches `BytesReceivedChanged` and `StateChanged`
//!   COM handlers (no polling timer). Emits `WebEvent::DownloadProgress` only while
//!   `Effect::WatchDownloads { on: true }` holds and numbers changed (plus once right before
//!   `DownloadFinished` so the finished row always knows its final size).
//! - **Pause / Resume / Cancel / EraseStore:** maps directly onto `ICoreWebView2DownloadOperation`
//!   `Pause()`, `Resume()`, and `Cancel()`. Cancelling or erasing a profile's store removes any
//!   partial file (`<path>` or `<path>.crdownload`) only when it is a regular file directly inside
//!   the downloads folder (never following symlinks).
//! - **Ended badly, cleaned up (#115):** a download that ends cancelled (by anything other than
//!   the person, who goes through `cancel`) or failed without resume reports `DownloadFailed`
//!   and loses its placeholders (`keep::placeholders`: Emblem's path, and WebView2's first
//!   `ResultFilePath` when it differs and is empty). A `COMPLETED` with no byte of an announced
//!   size is `DownloadFailed` too, never Done (`keep::finish_outcome`).
//! - **Held by SmartScreen (#84):** a program SmartScreen does not know arrives in full and then
//!   stays `IN_PROGRESS`: WebView2 waits for an answer in Edge's own download panel, and deletes
//!   the file when the browser closes. It has no event for this, so a download that has every byte
//!   and does not end ([`HELD_CHECK_MS`]) is reported as `DownloadHeld`. Edge's panel lists only
//!   downloads that are not `Handled`, so a program (`keep::is_program`) is not: the view closes the
//!   panel Edge then opens by itself, and opens it when the person asks (`View::ask_to_keep`). The
//!   answer is always given to Edge. **Delete** is `cancel`.
//! - **A view that goes (#115, #84):** a pending popup that is never adopted hands its placed
//!   downloads to its opener tab (`orphaned`), with the events held for them replayed under it.
//!   The engine keeps any view that still owns a download (`live_on`) hidden until it ends, since
//!   WebView2 stops the downloads of a view that closes (`WvEngine::dispose`).

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use emblem_domain::downloads::keep::{self, Finish, Hold};
use emblem_domain::{DialogKind, downloads, popups};
use emblem_engine::WebEvent;
use emblem_primitives::{DownloadId, SiteUrl, StoreKey, SurfaceId, TabId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON, COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED,
    COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED, COREWEBVIEW2_DOWNLOAD_STATE,
    COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED, COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS,
    COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED, ICoreWebView2DownloadOperation,
    ICoreWebView2DownloadStartingEventArgs,
};
use webview2_com::{BytesReceivedChangedEventHandler, StateChangedEventHandler, take_pwstr};
use windows::core::{BOOL, HSTRING, PCWSTR, PWSTR};

use crate::dialog::{Desk, Handler, Once};
use crate::{DownloadSetup, Events, later, nav, view, wv};

/// Maximum buffered download events held for one pending popup view before `AdoptView`.
const HELD_PER_VIEW: usize = 64;

/// Maximum live downloads (running or awaiting confirmation) per view.
pub const MAX_HELD_PER_VIEW: usize = 16;

/// Maximum paused or failed-resumable downloads kept per view.
pub const MAX_KEPT_PER_VIEW: usize = 64;

/// Placeholder tab id for download events buffered while a popup view is still pending.
const PENDING_TAB: TabId = TabId(0);

/// Maximum lifetime of an expected `Effect::StartDownload` marker before expiry.
const EXPECTED_DOWNLOAD_TTL: Duration = Duration::from_secs(15);

/// Lifetime of the trust a Save pick in the context menu gives its one URL. WebView2's
/// `saveLinkAs` / `saveImageAs` first show a Save As file picker and raise `DownloadStarting` only
/// once it is answered, so this covers a person taking their time in the picker. It is one-shot,
/// for the exact URL the person chose to save, and never given without a pick.
const SAVE_PICK_TTL: Duration = Duration::from_secs(120);

/// How often a running download is looked at for a hold: it counts as held when it had every byte at
/// two looks in a row. An ordinary one ends well under a second after its last byte; a slow virus
/// scan may take longer, and then `DownloadFinished` simply follows. No timer runs with no download.
const HELD_CHECK_MS: u32 = 3_000;

/// Maximum concurrent expected `StartDownload` entries remembered per view.
const MAX_EXPECTED_DOWNLOADS: usize = 16;

/// Whether a view has room for one more download under the per-view caps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Room {
    Yes,
    TooManyLive,
    TooManyKept,
}

/// Lifecycle phase of one download tracked by `emblem-web-wv2`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Phase {
    /// Held behind a `DialogKind::Download` deferral awaiting user confirmation.
    AwaitingDialog,
    /// Actively downloading (`ICoreWebView2DownloadOperation` running).
    Running,
    /// Paused by `Effect::PauseDownload`.
    Paused,
    /// Interrupted with `CanResume == true`, kept for `Effect::ResumeDownload`.
    Failed,
}

fn room_for_one_more(phases: impl IntoIterator<Item = Phase>) -> Room {
    let (mut live, mut kept) = (0_usize, 0_usize);
    for phase in phases {
        match phase {
            Phase::AwaitingDialog | Phase::Running => live = live.saturating_add(1),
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

/// Next download id after `seed_download_ids`: raises the counter and never lowers it.
pub(crate) fn seeded(current: u64, seed: u64) -> u64 {
    current.max(seed)
}

/// Picks the unsanitized file name suggestion for a WebView2 download:
/// 1. Server's `Content-Disposition` filename (before Chromium rewrites `/` or characters).
/// 2. Basename of WebView2's default `ResultFilePath`.
/// 3. `downloads::FALLBACK_NAME`.
pub(crate) fn suggested_name(
    content_disposition: Option<&str>,
    result_file_path: Option<&str>,
) -> String {
    if let Some(disp) = content_disposition
        && let Some(name) = downloads::disposition_filename(disp)
        && !name.trim().is_empty()
    {
        return name;
    }
    if let Some(path) = result_file_path
        && let Some(base) = Path::new(path).file_name()
    {
        let text = base.to_string_lossy();
        if !text.trim().is_empty() {
            return text.into_owned();
        }
    }
    downloads::FALLBACK_NAME.to_owned()
}

/// Converts WebView2's signed `BytesReceived` and `TotalBytesToReceive` (`-1` when unknown) into
/// `WebEvent::DownloadProgress` numbers.
pub(crate) fn progress_numbers(done_raw: i64, total_raw: i64) -> (u64, Option<u64>) {
    let done = u64::try_from(done_raw).unwrap_or(0);
    let total = u64::try_from(total_raw).ok().filter(|&t| t > 0);
    (done, total)
}

/// How an `INTERRUPTED` download state transition should be handled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum InterruptOutcome {
    /// Expected user pause with resume capability intact; emit nothing (engine already set `Paused`).
    PausedKept,
    /// Download failed (or a pause lost resume capability); emit `DownloadFailed { resumable }`.
    Failed { resumable: bool },
    /// Externally cancelled while not already removed.
    Cancelled,
}

/// Pure classifier for `COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED` transitions.
pub(crate) fn classify_interrupt(
    phase: Phase,
    reason: COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON,
    can_resume: bool,
) -> InterruptOutcome {
    if reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED {
        return InterruptOutcome::Cancelled;
    }
    if phase == Phase::Paused && reason == COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED {
        return if can_resume {
            InterruptOutcome::PausedKept
        } else {
            InterruptOutcome::Failed { resumable: false }
        };
    }
    InterruptOutcome::Failed {
        resumable: can_resume,
    }
}

/// Per-view trust tracker deciding whether an incoming `DownloadStarting` was initiated by the
/// person / engine (proceed immediately) or by unprompted page script (ask via
/// `DialogKind::Download`).
#[derive(Debug)]
pub(crate) struct TrustTracker {
    /// First navigation of a gesture-opened popup window is trusted until a page commits.
    first_popup_nav: bool,
    /// URLs the person or engine asked to download (`Effect::StartDownload`, a context-menu Save
    /// pick), each trusted once until its deadline.
    expected_downloads: Vec<(String, Instant)>,
    /// URL requested via `Effect::Navigate` (matched by the next `NavigationStarting`).
    engine_nav_url: Option<String>,
    /// True after `Effect::Reload` until the next `NavigationStarting`.
    engine_reload: bool,
    /// True while the currently in-flight main-frame navigation is trusted.
    nav_trusted: bool,
}

impl TrustTracker {
    pub(crate) fn new(is_popup: bool) -> Self {
        Self {
            first_popup_nav: is_popup,
            expected_downloads: Vec::new(),
            engine_nav_url: None,
            engine_reload: false,
            nav_trusted: is_popup,
        }
    }

    /// Marks `url` as an expected download from `Effect::StartDownload`.
    pub(crate) fn expect_start_download(&mut self, url: &SiteUrl, now: Instant) {
        self.expect_url(url, now, EXPECTED_DOWNLOAD_TTL);
        self.engine_nav_url = Some(url.as_str().to_owned());
        self.nav_trusted = true;
    }

    /// Pre-authorizes `url` alone (one-shot, [`SAVE_PICK_TTL`]) without trusting unrelated
    /// script-driven navigations: called when the person picks a Save item in the host-drawn
    /// context menu (`context_menu::run_pending`), never when the menu merely opens.
    pub(crate) fn expect_save_pick(&mut self, url: &SiteUrl, now: Instant) {
        self.expect_url(url, now, SAVE_PICK_TTL);
    }

    fn expect_url(&mut self, url: &SiteUrl, now: Instant, ttl: Duration) {
        self.prune_expected(now);
        let Some(deadline) = now.checked_add(ttl) else {
            return;
        };
        if self.expected_downloads.len() >= MAX_EXPECTED_DOWNLOADS {
            self.expected_downloads.remove(0);
        }
        self.expected_downloads
            .push((url.as_str().to_owned(), deadline));
    }

    /// Records an engine-initiated `Effect::Navigate(url)`.
    pub(crate) fn on_engine_navigate(&mut self, url: &SiteUrl) {
        self.engine_nav_url = Some(url.as_str().to_owned());
        self.engine_reload = false;
    }

    /// Records an engine-initiated `Effect::Reload`.
    pub(crate) fn on_engine_reload(&mut self) {
        self.engine_reload = true;
    }

    /// Updates navigation trust when `NavigationStarting` fires.
    ///
    /// Note: WebView2's `NavigationStartingEventArgs::IsUserInitiated` is `true` even for
    /// programmatic `location.href = ...` drive-by scripts, so we deliberately do NOT trust it
    /// here; only explicit engine navigations, reloads, redirects from trusted navigations, and
    /// the first navigation of a gesture-opened popup carry trust across `NavigationStarting`.
    pub(crate) fn on_nav_starting(&mut self, uri: &str, is_redirected: bool) {
        let matches_engine = self
            .engine_nav_url
            .as_deref()
            .is_some_and(|wanted| urls_match(wanted, uri));
        let from_reload = self.engine_reload;
        if !is_redirected {
            self.engine_nav_url = None;
            self.engine_reload = false;
        }
        let inherit_redirect = is_redirected && self.nav_trusted;
        self.nav_trusted =
            matches_engine || from_reload || inherit_redirect || self.first_popup_nav;
    }

    /// Clears transient navigation trust once a document commits / finishes loading so later
    /// script-driven downloads (`setTimeout(() => location.href = ...)`) must ask.
    pub(crate) fn on_page_committed(&mut self) {
        self.first_popup_nav = false;
        self.nav_trusted = false;
        self.engine_nav_url = None;
        self.engine_reload = false;
    }

    /// Evaluates whether a `DownloadStarting` for `uri` is trusted, consuming one-shot markers.
    pub(crate) fn consume_download_trust(
        &mut self,
        uri: &str,
        gesture_taken: bool,
        now: Instant,
    ) -> bool {
        self.prune_expected(now);
        if let Some(pos) = self
            .expected_downloads
            .iter()
            .position(|(wanted, _)| urls_match(wanted, uri))
        {
            self.expected_downloads.remove(pos);
            self.nav_trusted = false;
            self.first_popup_nav = false;
            return true;
        }
        if self.nav_trusted {
            self.nav_trusted = false;
            self.first_popup_nav = false;
            if !self.expected_downloads.is_empty() {
                // Redirected `StartDownload`: drop the oldest pending expectation.
                self.expected_downloads.remove(0);
            }
            return true;
        }
        gesture_taken
    }

    fn prune_expected(&mut self, now: Instant) {
        self.expected_downloads
            .retain(|(_, deadline)| now <= *deadline);
    }
}

fn urls_match(a: &str, b: &str) -> bool {
    if a == b {
        return true;
    }
    match (SiteUrl::parse(a), SiteUrl::parse(b)) {
        (Ok(ua), Ok(ub)) => ua.as_str() == ub.as_str(),
        _ => false,
    }
}

/// Where a download originated.
#[derive(Debug, Clone)]
pub(crate) struct Source {
    /// Owning tab id; `None` while the view is a pending popup awaiting `AdoptView`.
    pub(crate) tab: Option<TabId>,
    /// Owning view's `SurfaceId`.
    pub(crate) surface: SurfaceId,
    /// True when initiated by the person / engine (skip `DialogKind::Download`).
    pub(crate) trusted: bool,
    pub(crate) private: bool,
    pub(crate) store: StoreKey,
    /// Last committed page URL on the view (named in `DialogKind::Download`).
    pub(crate) page: Option<SiteUrl>,
}

/// Deletes a cancelled or store-erased download's partial file (`path` and any Chromium
/// `<path>.crdownload` sibling), strictly verifying `downloads::is_direct_child` and
/// `symlink_metadata().is_file()` so symlinks and paths outside `dir` are never touched.
pub fn remove_partial(dir: &Path, path: &Path) -> bool {
    let removed_main = remove_direct_file(dir, path);
    let mut cr_os = OsString::from(path.as_os_str());
    cr_os.push(".crdownload");
    let cr_path = PathBuf::from(cr_os);
    let removed_cr = remove_direct_file(dir, &cr_path);
    removed_main || removed_cr
}

fn remove_direct_file(dir: &Path, path: &Path) -> bool {
    downloads::is_direct_child(dir, path)
        && path
            .symlink_metadata()
            .is_ok_and(|m| m.file_type().is_file())
        && std::fs::remove_file(path).is_ok()
}

struct Item {
    source: Source,
    operation: Option<ICoreWebView2DownloadOperation>,
    bytes_token: Option<i64>,
    state_token: Option<i64>,
    path: Option<PathBuf>,
    /// WebView2's own first `ResultFilePath`, before Emblem chose `path`: removed too when a
    /// download ends cancelled or failed, if it differs, is empty and sits in the folder.
    original: Option<PathBuf>,
    last: Option<(u64, Option<u64>)>,
    phase: Phase,
    /// A look for a hold is due (`look_for_a_hold`).
    looking: bool,
    /// Edge's panel lists this download (it is not `Handled`), so the person can be asked there.
    in_panel: bool,
}

impl Item {
    fn pending(&self) -> bool {
        self.source.tab.is_none()
    }

    fn detach_handlers(&mut self) {
        if let Some(op) = &self.operation {
            if let Some(tok) = self.bytes_token.take() {
                // SAFETY: unregisters our `BytesReceivedChanged` token on a live download op.
                let _ok = unsafe { op.remove_BytesReceivedChanged(tok) };
            }
            if let Some(tok) = self.state_token.take() {
                // SAFETY: unregisters our `StateChanged` token on a live download op.
                let _ok = unsafe { op.remove_StateChanged(tok) };
            }
        }
    }
}

impl Drop for Item {
    fn drop(&mut self) {
        self.detach_handlers();
    }
}

/// Manages every WebView2 download for one [`crate::WvEngine`].
pub(crate) struct Downloads {
    setup: DownloadSetup,
    events: Events,
    desk: Weak<Desk>,
    next: Cell<u64>,
    items: RefCell<BTreeMap<DownloadId, Item>>,
    held: RefCell<Vec<(SurfaceId, WebEvent)>>,
    watching: Cell<bool>,
    refused: Cell<u64>,
    me: RefCell<Weak<Downloads>>,
}

impl Downloads {
    pub(crate) fn new(setup: DownloadSetup, events: Events, desk: Weak<Desk>) -> Rc<Downloads> {
        let first = setup.first_id.0.max(1);
        let this = Rc::new(Downloads {
            setup,
            events,
            desk,
            next: Cell::new(first),
            items: RefCell::new(BTreeMap::new()),
            held: RefCell::new(Vec::new()),
            watching: Cell::new(false),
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

    pub(crate) fn dir(&self) -> &Path {
        &self.setup.dir
    }

    /// Raises the next download id to at least `next` (`WebEngine::seed_download_ids`).
    pub(crate) fn seed(&self, next: u64) {
        self.next.set(seeded(self.next.get(), next));
    }

    pub(crate) fn held(&self) -> usize {
        self.items.try_borrow().map_or(0, |i| i.len())
    }

    pub(crate) fn refused(&self) -> u64 {
        self.refused.get()
    }

    /// Sends `event` immediately, or holds it if `id` belongs to a still-pending popup view.
    fn emit(&self, id: DownloadId, event: WebEvent) {
        let pending_surface = self.items.try_borrow().ok().and_then(|items| {
            items
                .get(&id)
                .filter(|i| i.pending())
                .map(|i| i.source.surface)
        });
        let Some(surface) = pending_surface else {
            (self.events)(event);
            return;
        };
        if let Ok(mut held) = self.held.try_borrow_mut() {
            if matches!(event, WebEvent::DownloadProgress { .. }) {
                held.retain(|(s, h)| {
                    !(*s == surface
                        && matches!(h, WebEvent::DownloadProgress { id: i, .. } if *i == id))
                });
            }
            if held.iter().filter(|(s, _)| *s == surface).count() < HELD_PER_VIEW {
                held.push((surface, event));
            }
        }
    }

    fn drop_item(&self, id: DownloadId) {
        let gone = self
            .items
            .try_borrow_mut()
            .ok()
            .and_then(|mut items| items.remove(&id));
        drop(gone);
    }

    /// A download refused at its question goes: nothing of ours was placed, but an empty file at
    /// WebView2's own first suggestion is removed (`keep::placeholders`).
    fn drop_unplaced(&self, id: DownloadId) {
        let gone = self
            .items
            .try_borrow_mut()
            .ok()
            .and_then(|mut items| items.remove(&id));
        if let Some(item) = gone {
            self.remove_placeholders(&item);
        }
    }

    /// Entry point from `ICoreWebView2_4::add_DownloadStarting` on the UI thread.
    pub(crate) fn on_starting(&self, source: Source, args: ICoreWebView2DownloadStartingEventArgs) {
        // Edge's own download UI is off, except below for a program SmartScreen may ask about.
        // SAFETY: marks `DownloadStarting` handled on live COM event args.
        let _h = unsafe { args.SetHandled(true) };

        // SAFETY: reads the live `ICoreWebView2DownloadOperation` from event args.
        let Ok(op) = (unsafe { args.DownloadOperation() }) else {
            // SAFETY: cancels download if operation object cannot be acquired.
            let _c = unsafe { args.SetCancel(true) };
            return;
        };

        // Enforce per-view caps before assigning an id or emitting any event.
        let room = self.items.try_borrow().map_or(Room::Yes, |items| {
            room_for_one_more(
                items
                    .values()
                    .filter(|i| i.source.surface == source.surface)
                    .map(|i| i.phase),
            )
        });
        if room != Room::Yes {
            // SAFETY: cancels excess download beyond per-view cap.
            let _c = unsafe { args.SetCancel(true) };
            let refused = self.refused.get().saturating_add(1);
            self.refused.set(refused);
            if refused == 1 || refused.is_multiple_of(100) {
                let limit = match room {
                    Room::TooManyKept => format!("{MAX_KEPT_PER_VIEW} paused or interrupted"),
                    _ => format!("{MAX_HELD_PER_VIEW} running"),
                };
                wv::report(&format!(
                    "a view already has {limit} downloads: another was cancelled ({refused} refused so far)"
                ));
            }
            return;
        }

        let uri = read_pwstr(|p| {
            // SAFETY: reads download URI into `CoTaskMemAlloc` string freed by `take_pwstr`.
            unsafe { op.Uri(p) }
        });
        let disp = read_pwstr(|p| {
            // SAFETY: reads `Content-Disposition` into `CoTaskMemAlloc` string freed by `take_pwstr`.
            unsafe { op.ContentDisposition(p) }
        });
        let default_path = read_pwstr(|p| {
            // SAFETY: reads suggested `ResultFilePath` into `CoTaskMemAlloc` string freed by `take_pwstr`.
            unsafe { args.ResultFilePath(p) }
        });

        let url = uri.as_deref().and_then(nav::safe_url);
        let suggested = suggested_name(disp.as_deref(), default_path.as_deref());

        let in_panel = keep::is_program(&downloads::sanitize(&suggested));
        if in_panel {
            // SAFETY: lets Edge's panel list the download, on live COM event args.
            let _h = unsafe { args.SetHandled(false) };
        }

        let origin = source.page.clone().or_else(|| url.clone());
        let site = origin
            .as_ref()
            .and_then(|u| popups::site_of(u).or_else(|| u.host_str().map(str::to_owned)))
            .unwrap_or_default();

        let desk = self.desk.upgrade();
        let allowed = desk
            .as_ref()
            .is_some_and(|d| d.download_allowed(source.private, &site));

        let id = DownloadId(self.next.get());
        self.next.set(id.0.saturating_add(1));

        let initial_phase = if source.trusted || allowed {
            Phase::Running
        } else {
            Phase::AwaitingDialog
        };

        if let Ok(mut items) = self.items.try_borrow_mut() {
            items.insert(
                id,
                Item {
                    source: source.clone(),
                    operation: Some(op.clone()),
                    bytes_token: None,
                    state_token: None,
                    path: None,
                    original: default_path.as_deref().map(PathBuf::from),
                    last: None,
                    phase: initial_phase,
                    looking: false,
                    in_panel,
                },
            );
        }

        if source.trusted || allowed {
            if let Some(dest) = self.place_and_attach(id, &suggested, url, &op) {
                let wide = HSTRING::from(dest.as_os_str());
                // SAFETY: sets sanitized, collision-free destination path on live args.
                let _p = unsafe { args.SetResultFilePath(PCWSTR::from_raw(wide.as_ptr())) };
                // SAFETY: allows the trusted download to proceed.
                let _c = unsafe { args.SetCancel(false) };
            } else {
                // SAFETY: cancels download when destination folder could not be prepared.
                let _c = unsafe { args.SetCancel(true) };
            }
            return;
        }

        // Untrusted download: ask the person via `DialogKind::Download` behind a deferral.
        let (Some(desk), Some(tab), Some(origin)) = (desk, source.tab, origin) else {
            self.drop_item(id);
            // SAFETY: cannot ask without a tab/desk/origin; cancel safely.
            let _c = unsafe { args.SetCancel(true) };
            return;
        };

        // SAFETY: takes a deferral on live `DownloadStarting` args so confirmation is non-blocking.
        let Ok(deferral) = (unsafe { args.GetDeferral() }) else {
            self.drop_item(id);
            // SAFETY: cancel when deferral acquisition fails.
            let _c = unsafe { args.SetCancel(true) };
            return;
        };

        let me_accept = self.weak();
        let me_cancel = self.weak();
        let accept_name = suggested.clone();
        let accept_url = url.clone();
        let accept_op = op;
        let once = Once::new(Handler::Download {
            args,
            deferral,
            on_accept: Box::new(move || {
                let me = me_accept.upgrade()?;
                me.place_and_attach(id, &accept_name, accept_url, &accept_op)
            }),
            on_cancel: Box::new(move || {
                if let Some(me) = me_cancel.upgrade() {
                    me.drop_unplaced(id);
                }
            }),
        });

        let kind = DialogKind::Download {
            site: site.clone(),
            name: downloads::sanitize(&suggested),
        };
        if let Some(dialog_id) = desk.hold_download(source.surface, once, (source.private, site)) {
            (self.events)(WebEvent::Dialog {
                tab,
                id: dialog_id,
                kind,
                origin,
            });
        }
    }

    /// Places `id` into the downloads folder, emits `DownloadStarted`, and hooks COM progress and
    /// state handlers on `op`. Returns `None` (and emits `DownloadStarted` + `DownloadFailed`) if
    /// the downloads folder cannot be created.
    fn place_and_attach(
        &self,
        id: DownloadId,
        suggested: &str,
        url: Option<SiteUrl>,
        op: &ICoreWebView2DownloadOperation,
    ) -> Option<PathBuf> {
        let tab = {
            let mut items = self.items.try_borrow_mut().ok()?;
            let item = items.get_mut(&id)?;
            item.phase = Phase::Running;
            item.source.tab.unwrap_or(PENDING_TAB)
        };
        let dir = &self.setup.dir;
        let started_event = |path: &Path| WebEvent::DownloadStarted {
            tab,
            id,
            url: url.clone(),
            name: path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default(),
            path: path.to_string_lossy().into_owned(),
            no_pause: false,
        };
        if std::fs::create_dir_all(dir).is_err() {
            let would_be = dir.join(downloads::sanitize(suggested));
            self.emit(id, started_event(&would_be));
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

        self.attach_operation_handlers(id, op);
        self.look_for_a_hold(id);
        self.emit(id, started_event(&path));
        if self.watching.get() {
            self.send_progress(id, false);
        }
        Some(path)
    }

    fn attach_operation_handlers(&self, id: DownloadId, op: &ICoreWebView2DownloadOperation) {
        let weak_bytes = self.weak();
        let bytes_handler =
            BytesReceivedChangedEventHandler::create(Box::new(move |_sender, _| {
                wv::guard(|| {
                    if let Some(me) = weak_bytes.upgrade()
                        && me.watching.get()
                    {
                        me.send_progress(id, false);
                    }
                });
                Ok(())
            }));
        let mut bytes_token = 0_i64;
        // SAFETY: registers guarded `BytesReceivedChanged` COM handler on live download op.
        let bytes_ok = unsafe { op.add_BytesReceivedChanged(&bytes_handler, &mut bytes_token) };

        let weak_state = self.weak();
        let state_handler = StateChangedEventHandler::create(Box::new(move |_sender, _| {
            wv::guard(|| {
                if let Some(me) = weak_state.upgrade() {
                    me.on_state_changed(id);
                }
            });
            Ok(())
        }));
        let mut state_token = 0_i64;
        // SAFETY: registers guarded `StateChanged` COM handler on live download op.
        let state_ok = unsafe { op.add_StateChanged(&state_handler, &mut state_token) };

        if let Ok(mut items) = self.items.try_borrow_mut()
            && let Some(item) = items.get_mut(&id)
        {
            if bytes_ok.is_ok() {
                item.bytes_token = Some(bytes_token);
            }
            if state_ok.is_ok() {
                item.state_token = Some(state_token);
            }
        }
    }

    fn on_state_changed(&self, id: DownloadId) {
        let (phase, op) = {
            let Ok(items) = self.items.try_borrow() else {
                return;
            };
            let Some(item) = items.get(&id) else {
                return;
            };
            let Some(op) = item.operation.clone() else {
                return;
            };
            (item.phase, op)
        };

        let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
        // SAFETY: queries `State` on live `ICoreWebView2DownloadOperation`.
        if unsafe { op.State(&mut state) }.is_err() {
            return;
        }

        match state {
            COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED => {
                let mut done_raw = 0_i64;
                let mut total_raw = -1_i64;
                // SAFETY: queries `BytesReceived` on live download op.
                let _d = unsafe { op.BytesReceived(&mut done_raw) };
                // SAFETY: queries `TotalBytesToReceive` on live download op.
                let _t = unsafe { op.TotalBytesToReceive(&mut total_raw) };
                let (done, total) = progress_numbers(done_raw, total_raw);
                match keep::finish_outcome(done, total) {
                    Finish::Done => {
                        // Always report final size right before finishing so finished rows
                        // display it even if `emblem://downloads` was not open during the transfer.
                        self.send_progress(id, true);
                        self.emit(id, WebEvent::DownloadFinished { id });
                        self.drop_item(id);
                    }
                    Finish::Empty => {
                        // The server announced a size and nothing arrived (#115): never Done.
                        self.fail_and_clean(id);
                    }
                }
            }
            COREWEBVIEW2_DOWNLOAD_STATE_INTERRUPTED => {
                let mut reason = COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON::default();
                // SAFETY: reads `InterruptReason` on live download op.
                let _r = unsafe { op.InterruptReason(&mut reason) };
                let mut can_resume = BOOL(0);
                // SAFETY: reads `CanResume` on live download op.
                let _c = unsafe { op.CanResume(&mut can_resume) };

                match classify_interrupt(phase, reason, can_resume.as_bool()) {
                    InterruptOutcome::PausedKept => {
                        // Engine already moved row to `Paused`; keep op alive for `ResumeDownload`.
                    }
                    InterruptOutcome::Failed { resumable } => {
                        if resumable {
                            if let Ok(mut items) = self.items.try_borrow_mut()
                                && let Some(item) = items.get_mut(&id)
                            {
                                item.phase = Phase::Failed;
                            }
                            self.emit(
                                id,
                                WebEvent::DownloadFailed {
                                    id,
                                    resumable: true,
                                },
                            );
                        } else {
                            self.fail_and_clean(id);
                        }
                    }
                    InterruptOutcome::Cancelled => {
                        // A cancel by the person goes through `cancel`, which drops the item
                        // first; this one came from elsewhere (WebView2, the page), so the row
                        // must not keep saying it runs.
                        self.fail_and_clean(id);
                    }
                }
            }
            COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS if self.watching.get() => {
                self.send_progress(id, false);
            }
            _ => {}
        }
    }

    /// (phase, state, bytes, size) of download `id` now.
    fn numbers(
        &self,
        id: DownloadId,
    ) -> Option<(Phase, COREWEBVIEW2_DOWNLOAD_STATE, u64, Option<u64>)> {
        let (phase, op) = {
            let items = self.items.try_borrow().ok()?;
            let item = items.get(&id)?;
            (item.phase, item.operation.clone()?)
        };
        let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
        // SAFETY: queries `State` on a live download op.
        unsafe { op.State(&mut state) }.ok()?;
        let (mut done, mut total) = (0_i64, -1_i64);
        // SAFETY: queries `BytesReceived` on a live download op.
        unsafe { op.BytesReceived(&mut done) }.ok()?;
        // SAFETY: queries `TotalBytesToReceive` on a live download op.
        unsafe { op.TotalBytesToReceive(&mut total) }.ok()?;
        let (done, total) = progress_numbers(done, total);
        Some((phase, state, done, total))
    }

    fn looks_held(&self, id: DownloadId) -> bool {
        self.numbers(id).is_some_and(|(phase, state, done, total)| {
            let going = phase == Phase::Running && state == COREWEBVIEW2_DOWNLOAD_STATE_IN_PROGRESS;
            keep::is_held(going, done, total)
        })
    }

    /// Looks at download `id` every [`HELD_CHECK_MS`] while it runs (WebView2 sends no event for the
    /// last byte): one that had every byte at two looks in a row is held. One look at a time.
    fn look_for_a_hold(&self, id: DownloadId) {
        if let Ok(mut items) = self.items.try_borrow_mut()
            && let Some(item) = items.get_mut(&id)
            && !item.looking
        {
            item.looking = true;
        } else {
            return;
        }
        let whole = self.looks_held(id);
        let me = self.weak();
        later::run_in(HELD_CHECK_MS, move || {
            let Some(me) = me.upgrade() else { return };
            let now = me.items.try_borrow_mut().ok().and_then(|mut items| {
                let item = items.get_mut(&id)?;
                item.looking = false;
                let tab = item.source.tab.unwrap_or(PENDING_TAB);
                Some((item.phase, item.in_panel.then_some(tab)))
            });
            let phase = now.map(|(phase, _)| phase);
            if whole && me.looks_held(id) {
                let tab = now.and_then(|(_, tab)| tab);
                me.emit(id, WebEvent::DownloadHeld { id, tab });
            } else if phase == Some(Phase::Running) {
                me.look_for_a_hold(id);
            }
        });
    }

    /// Edge's panel did not show for the held download `id`: the row offers another way.
    pub(crate) fn cannot_ask(&self, id: DownloadId) {
        if self.looks_held(id) {
            self.emit(id, WebEvent::DownloadHeld { id, tab: None });
        }
    }

    fn send_progress(&self, id: DownloadId, force_final: bool) {
        let numbers = {
            let Ok(mut items) = self.items.try_borrow_mut() else {
                return;
            };
            let Some(item) = items.get_mut(&id) else {
                return;
            };
            if !force_final && item.phase != Phase::Running {
                return;
            }
            let Some(op) = &item.operation else {
                return;
            };
            let mut done_raw = 0_i64;
            let mut total_raw = -1_i64;
            // SAFETY: queries `BytesReceived` on live download op.
            let _d = unsafe { op.BytesReceived(&mut done_raw) };
            // SAFETY: queries `TotalBytesToReceive` on live download op.
            let _t = unsafe { op.TotalBytesToReceive(&mut total_raw) };
            let (done, total) = progress_numbers(done_raw, total_raw);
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

    /// `Effect::WatchDownloads { on }`: when turned on, immediately emits current progress for
    /// running downloads; when off, suppresses progress events (zero polling timer either way).
    pub(crate) fn watch(&self, on: bool) {
        self.watching.set(on);
        if !on {
            return;
        }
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
            self.send_progress(id, false);
        }
    }

    /// `Effect::PauseDownload { id }`.
    pub(crate) fn pause(&self, id: DownloadId) {
        let op = {
            let Ok(mut items) = self.items.try_borrow_mut() else {
                return;
            };
            let Some(item) = items.get_mut(&id).filter(|i| i.phase == Phase::Running) else {
                return;
            };
            item.phase = Phase::Paused;
            item.operation.clone()
        };
        let Some(op) = op else {
            self.emit(
                id,
                WebEvent::DownloadFailed {
                    id,
                    resumable: false,
                },
            );
            self.drop_item(id);
            return;
        };
        // SAFETY: pauses the live WebView2 download operation on the UI thread.
        if let Err(e) = unsafe { op.Pause() } {
            let mut state = COREWEBVIEW2_DOWNLOAD_STATE::default();
            // SAFETY: checks whether the download already finished before failing it.
            let already_done = unsafe { op.State(&mut state) }.is_ok()
                && state == COREWEBVIEW2_DOWNLOAD_STATE_COMPLETED;
            if !already_done {
                wv::report(&format!("DownloadOperation::Pause failed: {e}"));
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

    /// `Effect::ResumeDownload { id }`.
    pub(crate) fn resume(&self, id: DownloadId) {
        let op = {
            let Ok(mut items) = self.items.try_borrow_mut() else {
                return;
            };
            let Some(item) = items
                .get_mut(&id)
                .filter(|i| matches!(i.phase, Phase::Paused | Phase::Failed))
            else {
                drop(items);
                self.emit(
                    id,
                    WebEvent::DownloadFailed {
                        id,
                        resumable: false,
                    },
                );
                self.drop_item(id);
                return;
            };
            item.phase = Phase::Running;
            item.operation.clone()
        };
        let Some(op) = op else {
            self.emit(
                id,
                WebEvent::DownloadFailed {
                    id,
                    resumable: false,
                },
            );
            self.drop_item(id);
            return;
        };
        // SAFETY: resumes the live interrupted WebView2 download operation on the UI thread.
        if let Err(e) = unsafe { op.Resume() } {
            wv::report(&format!("DownloadOperation::Resume failed: {e}"));
            self.emit(
                id,
                WebEvent::DownloadFailed {
                    id,
                    resumable: false,
                },
            );
            self.drop_item(id);
        } else {
            self.look_for_a_hold(id);
        }
    }

    /// `Effect::CancelDownload { id }`: cancels operation, removes partial file directly in the
    /// downloads folder, and drops the item.
    pub(crate) fn cancel(&self, id: DownloadId) {
        let Some(mut item) = self
            .items
            .try_borrow_mut()
            .ok()
            .and_then(|mut items| items.remove(&id))
        else {
            return;
        };
        item.detach_handlers();
        if let Some(op) = &item.operation {
            // SAFETY: cancels the live WebView2 download operation on the UI thread.
            let _ok = unsafe { op.Cancel() };
        }
        // One still asking has no path of ours: only an empty WebView2 suggestion can go.
        self.remove_placeholders(&item);
        drop(item);
    }

    /// Download `id` ended failed (not resumable) or cancelled by something other than the
    /// person: `DownloadFailed`, its placeholders removed, the item dropped.
    fn fail_and_clean(&self, id: DownloadId) {
        self.emit(
            id,
            WebEvent::DownloadFailed {
                id,
                resumable: false,
            },
        );
        let gone = self
            .items
            .try_borrow_mut()
            .ok()
            .and_then(|mut items| items.remove(&id));
        if let Some(mut item) = gone {
            item.detach_handlers();
            self.remove_placeholders(&item);
        }
    }

    /// Removes an ended download's placeholders (`keep::placeholders`): its own path (and its
    /// `.crdownload`), and WebView2's first suggestion when that differs and is empty. Each only
    /// as a regular file directly in the downloads folder, never through a link.
    fn remove_placeholders(&self, item: &Item) {
        let dir = &self.setup.dir;
        let original = item.original.as_deref().map(|o| {
            let len = o
                .symlink_metadata()
                .ok()
                .filter(|m| m.file_type().is_file())
                .map(|m| m.len());
            (o, len)
        });
        for path in keep::placeholders(dir, item.path.as_deref(), original) {
            if item.path.as_deref() == Some(path.as_path()) {
                let _removed = remove_partial(dir, &path);
            } else {
                let _removed = remove_direct_file(dir, &path);
            }
        }
    }

    /// Cancels every download belonging to `key` (`Effect::EraseStore`). Emits
    /// `DownloadFailed { id, resumable: false }` for each placed download before cancelling.
    pub(crate) fn cancel_for_store(&self, key: &StoreKey) -> usize {
        let ids: Vec<(DownloadId, bool)> = self
            .items
            .try_borrow()
            .map(|items| {
                items
                    .iter()
                    .filter(|(_, item)| !item.source.private && &item.source.store == key)
                    .map(|(id, item)| (*id, item.path.is_some()))
                    .collect()
            })
            .unwrap_or_default();
        for &(id, had_started) in &ids {
            if had_started {
                self.emit(
                    id,
                    WebEvent::DownloadFailed {
                        id,
                        resumable: false,
                    },
                );
            }
            self.cancel(id);
        }
        if !ids.is_empty() {
            wv::report(&format!(
                "{} download(s) cancelled: their data store was erased",
                ids.len()
            ));
        }
        ids.len()
    }

    /// Pending popup view `surface` was adopted as `tab`: rebind its downloads and replay buffered
    /// download events under `tab`.
    pub(crate) fn adopted(&self, surface: SurfaceId, tab: TabId) {
        if let Ok(mut items) = self.items.try_borrow_mut() {
            for item in items.values_mut() {
                if item.pending() && item.source.surface == surface {
                    item.source.tab = Some(tab);
                }
            }
        }
        self.replay_held(surface, tab);
    }

    fn replay_held(&self, surface: SurfaceId, tab: TabId) {
        let out: Vec<WebEvent> = match self.held.try_borrow_mut() {
            Ok(mut held) => keep::take_held(&mut held, &surface)
                .into_iter()
                .map(|e| view::rebind_tab(e, tab))
                .collect(),
            Err(_) => Vec::new(),
        };
        for event in out {
            (self.events)(event);
        }
    }

    /// Pending popup view `surface`, opened by `opener`, will never be adopted (rejected, its
    /// page closed it, its opener went, or it expired: #115, #84). Its placed downloads are kept
    /// and move to `opener`, and the events held for them go out under it; one still waiting
    /// for an answer is cancelled (`keep::orphan_split`). The caller keeps the view alive,
    /// hidden, while it owns a download (`live_on`).
    pub(crate) fn orphaned(&self, surface: SurfaceId, opener: TabId) {
        let (keep, cancel) = {
            let Ok(mut items) = self.items.try_borrow_mut() else {
                return;
            };
            let (keep, cancel) = keep::orphan_split(
                items
                    .iter()
                    .filter(|(_, i)| i.pending() && i.source.surface == surface)
                    .map(|(id, i)| {
                        let hold = if i.phase == Phase::AwaitingDialog {
                            Hold::Asking
                        } else {
                            Hold::Placed
                        };
                        (*id, hold)
                    }),
            );
            for id in &keep {
                if let Some(item) = items.get_mut(id) {
                    item.source.tab = Some(opener);
                }
            }
            (keep, cancel)
        };
        for id in cancel {
            self.cancel(id);
        }
        // Their events, in order, under the opener; events of a cancelled one go with it.
        if keep.is_empty() {
            if let Ok(mut held) = self.held.try_borrow_mut() {
                held.retain(|(s, _)| *s != surface);
            }
        } else {
            self.replay_held(surface, opener);
        }
    }

    /// How many downloads of view `surface` have a file and have not ended (running, paused,
    /// failed and resumable): while any is left, the view must not be closed, since WebView2
    /// stops the downloads of a view that closes. One still asking does not count: closing the
    /// view answers its question with a cancel.
    pub(crate) fn live_on(&self, surface: SurfaceId) -> usize {
        self.items.try_borrow().map_or(0, |items| {
            items
                .values()
                .filter(|i| i.source.surface == surface && i.phase != Phase::AwaitingDialog)
                .count()
        })
    }

    /// No room to keep view `surface` (`keep::KeepView::Full`): its downloads are reported failed
    /// and cancelled (placeholders removed) before the view goes, never left looking like they run.
    pub(crate) fn fail_all_of(&self, surface: SurfaceId) -> usize {
        let ids: Vec<DownloadId> = self
            .items
            .try_borrow()
            .map(|items| {
                items
                    .iter()
                    .filter(|(_, i)| i.source.surface == surface)
                    .map(|(id, _)| *id)
                    .collect()
            })
            .unwrap_or_default();
        for &id in &ids {
            let placed = self
                .items
                .try_borrow()
                .is_ok_and(|items| items.get(&id).is_some_and(|i| i.path.is_some()));
            if placed {
                self.emit(
                    id,
                    WebEvent::DownloadFailed {
                        id,
                        resumable: false,
                    },
                );
            }
            self.cancel(id);
        }
        ids.len()
    }

    /// Cancels all tracked downloads on engine teardown (`WvEngine::drop`).
    pub(crate) fn cancel_all(&self) {
        let ids: Vec<DownloadId> = self
            .items
            .try_borrow()
            .map(|items| items.keys().copied().collect())
            .unwrap_or_default();
        for id in ids {
            self.cancel(id);
        }
        if let Ok(mut held) = self.held.try_borrow_mut() {
            held.clear();
        }
    }
}

fn read_pwstr(getter: impl FnOnce(*mut PWSTR) -> windows::core::Result<()>) -> Option<String> {
    let mut raw = PWSTR::null();
    if getter(&mut raw).is_ok() && !raw.is_null() {
        Some(take_pwstr(raw))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use webview2_com::Microsoft::Web::WebView2::Win32::{
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED,
        COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE,
    };

    #[test]
    fn room_caps_live_at_16_and_kept_at_64() {
        let live16 = std::iter::repeat_n(Phase::Running, MAX_HELD_PER_VIEW);
        assert_eq!(room_for_one_more(live16), Room::TooManyLive);

        let waiting16 = std::iter::repeat_n(Phase::AwaitingDialog, MAX_HELD_PER_VIEW);
        assert_eq!(room_for_one_more(waiting16), Room::TooManyLive);

        // 16 paused downloads do not block a fresh click, up to MAX_KEPT_PER_VIEW (64).
        let paused16 = std::iter::repeat_n(Phase::Paused, MAX_HELD_PER_VIEW);
        assert_eq!(room_for_one_more(paused16), Room::Yes);

        let kept64 = std::iter::repeat_n(Phase::Failed, MAX_KEPT_PER_VIEW);
        assert_eq!(room_for_one_more(kept64), Room::TooManyKept);
    }

    #[test]
    fn suggested_name_prefers_content_disposition_then_path_then_fallback() {
        assert_eq!(
            suggested_name(
                Some(r#"attachment; filename="report-2026.pdf""#),
                Some(r"C:\Users\me\Downloads\other.bin"),
            ),
            "report-2026.pdf"
        );
        assert_eq!(
            suggested_name(
                Some("attachment; filename*=UTF-8''my%20notes.txt"),
                Some(r"C:\tmp\x.bin"),
            ),
            "my notes.txt"
        );
        assert_eq!(
            suggested_name(None, Some(r"C:\Downloads\archive.zip")),
            "archive.zip"
        );
        assert_eq!(suggested_name(Some("inline"), None), "download");
        assert_eq!(suggested_name(None, Some("")), "download");
    }

    #[test]
    fn progress_numbers_and_seed_rules_hold() {
        assert_eq!(progress_numbers(0, -1), (0, None));
        assert_eq!(progress_numbers(-5, 0), (0, None));
        assert_eq!(progress_numbers(4096, 8192), (4096, Some(8192)));
        assert_eq!(seeded(1, 42), 42);
        assert_eq!(seeded(42, 7), 42);
    }

    #[test]
    fn classify_interrupt_distinguishes_pause_failure_and_cancel() {
        assert_eq!(
            classify_interrupt(
                Phase::Paused,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED,
                true,
            ),
            InterruptOutcome::PausedKept
        );
        assert_eq!(
            classify_interrupt(
                Phase::Paused,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_PAUSED,
                false,
            ),
            InterruptOutcome::Failed { resumable: false }
        );
        assert_eq!(
            classify_interrupt(
                Phase::Running,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_NETWORK_FAILED,
                true,
            ),
            InterruptOutcome::Failed { resumable: true }
        );
        assert_eq!(
            classify_interrupt(
                Phase::Running,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_SERVER_NO_RANGE,
                false,
            ),
            InterruptOutcome::Failed { resumable: false }
        );
        assert_eq!(
            classify_interrupt(
                Phase::Running,
                COREWEBVIEW2_DOWNLOAD_INTERRUPT_REASON_USER_CANCELED,
                false,
            ),
            InterruptOutcome::Cancelled
        );
    }

    #[test]
    fn a_save_pick_outlives_the_save_as_picker_but_not_forever() {
        let t0 = Instant::now();
        let file = SiteUrl::parse("http://127.0.0.1:8080/file.bin").unwrap();
        // The picker is answered 40 s after the pick: still the person's own download.
        let mut tr = TrustTracker::new(false);
        tr.expect_save_pick(&file, t0);
        assert!(tr.consume_download_trust(file.as_str(), false, t0 + Duration::from_secs(40)));
        // Never answered (picker cancelled): the trust lapses.
        tr.expect_save_pick(&file, t0);
        let late = t0 + SAVE_PICK_TTL + Duration::from_secs(1);
        assert!(!tr.consume_download_trust(file.as_str(), false, late));
        // `Effect::StartDownload` keeps its short window.
        tr.expect_start_download(&file, t0);
        tr.on_page_committed();
        let after = t0 + EXPECTED_DOWNLOAD_TTL + Duration::from_secs(1);
        assert!(!tr.consume_download_trust(file.as_str(), false, after));
    }

    #[test]
    fn trust_tracker_distinguishes_user_engine_redirect_popup_and_drive_by() {
        let t0 = Instant::now();
        let page = SiteUrl::parse("http://127.0.0.1:8080/page?auto=1").unwrap();
        let file = SiteUrl::parse("http://127.0.0.1:8080/file.bin").unwrap();
        let cdn = SiteUrl::parse("http://127.0.0.1:8080/cdn/file.bin").unwrap();

        // 1. Auto-download after page commits must NOT be trusted.
        let mut tr = TrustTracker::new(false);
        tr.on_engine_navigate(&page);
        tr.on_nav_starting(page.as_str(), false);
        tr.on_page_committed();
        tr.on_nav_starting(file.as_str(), false);
        assert!(!tr.consume_download_trust(file.as_str(), false, t0));

        // 2. Gesture-backed download IS trusted.
        assert!(tr.consume_download_trust(file.as_str(), true, t0));

        // 3. Engine Navigate to a file (with 302 redirect) -> trusted, then consumed.
        tr.on_engine_navigate(&file);
        tr.on_nav_starting(file.as_str(), false);
        tr.on_nav_starting(cdn.as_str(), true);
        assert!(tr.consume_download_trust(cdn.as_str(), false, t0));
        assert!(!tr.consume_download_trust(cdn.as_str(), false, t0));

        // 4. Effect::StartDownload -> trusted (even directly or across redirect).
        tr.expect_start_download(&file, t0);
        assert!(tr.consume_download_trust(file.as_str(), false, t0));

        // 4b. A context-menu Save pick trusts ONLY that exact URL, never an unrelated one.
        let other = SiteUrl::parse("http://127.0.0.1:8080/other.exe").unwrap();
        tr.expect_save_pick(&file, t0);
        assert!(!tr.consume_download_trust(other.as_str(), false, t0));
        assert!(tr.consume_download_trust(file.as_str(), false, t0));
        // ...once: a script repeating the same URL afterwards asks.
        assert!(!tr.consume_download_trust(file.as_str(), false, t0));

        // 5. Popup's first navigation is trusted, but later drive-by after commit is not.
        let mut popup = TrustTracker::new(true);
        popup.on_nav_starting(file.as_str(), false);
        assert!(popup.consume_download_trust(file.as_str(), false, t0));
        popup.on_page_committed();
        popup.on_nav_starting(file.as_str(), false);
        assert!(!popup.consume_download_trust(file.as_str(), false, t0));
    }

    #[test]
    fn remove_partial_deletes_only_direct_regular_files_and_crdownload() {
        let dir = tempfile::tempdir().unwrap();
        let sub = dir.path().join("sub");
        std::fs::create_dir_all(&sub).unwrap();

        let direct = dir.path().join("file.bin");
        let cr = dir.path().join("file.bin.crdownload");
        let nested = sub.join("nested.bin");
        std::fs::write(&direct, b"part").unwrap();
        std::fs::write(&cr, b"cr").unwrap();
        std::fs::write(&nested, b"keep").unwrap();

        assert!(remove_partial(dir.path(), &direct));
        assert!(!direct.exists());
        assert!(!cr.exists());

        // Nested file outside direct downloads folder is never removed.
        assert!(!remove_partial(dir.path(), &nested));
        assert!(nested.exists());
    }
}
