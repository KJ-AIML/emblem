//! Downloads (F8): every `WKDownload` of the engine, its delegate, its resume data, and the
//! progress timer.
//!
//! - A download comes from a navigation that became one (`delegates`: a response the page cannot
//!   show, a `Content-Disposition: attachment`, an `<a download>`), or from
//!   `Effect::StartDownload` (`startDownloadUsingRequest`). Each gets an id (`DownloadId`, from
//!   the first one the app gave, `DownloadSetup::first_id`) and a `DownloadDelegate`.
//! - `download:decideDestinationUsingResponse:suggestedFilename:completionHandler:` answers at
//!   once with `domain::downloads::destination`, in the downloads folder (`DownloadSetup::dir`,
//!   made if missing), with a probe of the real file system: never a file that exists, never a
//!   path outside the folder. A file that appears there before WebKit writes it is not
//!   overwritten: WebKit fails the download (`DownloadFailed`). Then `WebEvent::DownloadStarted`.
//! - `downloadDidFinish:` → `DownloadFinished` (a last `DownloadProgress` first, when the numbers
//!   moved); `download:didFailWithError:resumeData:` → `DownloadFailed {resumable}`, the resume
//!   data kept (memory only).
//! - **Pause** is `cancel:` with a resume-data handler: the data is kept in memory only; none is
//!   `DownloadFailed {resumable: false}`. **Resume** is `resumeDownloadFromResumeData:` on the
//!   tab's view, or a hidden view on the same data store when the tab is gone (`WkEngine`).
//!   **Cancel** is `cancel:` with no handler, and the resume data goes.
//! - **Progress, idle CPU at 0.** Only while `Effect::WatchDownloads {on: true}` holds *and* a
//!   download runs, an `NSTimer` of ours reads each running download's `NSProgress` twice a
//!   second (`POLL_SECONDS`) and sends `DownloadProgress` when its numbers changed. Otherwise
//!   there is no timer at all (`Watch::wants_timer`).
//!
//! Every WebKit callback here runs inside `wk::guard` (R5); every completion handler WebKit
//! gives is answered exactly once (`Destination`'s drop answers nil).

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::{Rc, Weak};

use block2::RcBlock;
use emblem_engine::WebEvent;
use emblem_primitives::{DownloadId, SiteUrl, TabId};
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, Message, define_class, msg_send};
use objc2_foundation::{
    NSData, NSError, NSHTTPURLResponse, NSProgressReporting, NSRunLoop, NSRunLoopCommonModes,
    NSString, NSTimer, NSURL, NSURLResponse,
};
use objc2_web_kit::{WKDownload, WKDownloadDelegate, WKWebView, WKWebsiteDataStore};

use crate::wk;

/// How often the timer reads the progress, in seconds (2 Hz).
pub const POLL_SECONDS: f64 = 0.5;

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

/// What a download is doing, as web-wk knows it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Running,
    /// Paused by the engine: the failure WebKit may report for its cancel is ours.
    Paused,
    /// Finished, failed or cancelled.
    Over,
}

/// One download.
struct Item {
    tab: TabId,
    download: Option<Retained<WKDownload>>,
    delegate: Retained<DownloadDelegate>,
    /// Where it goes, once decided.
    path: Option<PathBuf>,
    /// Memory only.
    resume: Option<Retained<NSData>>,
    /// The data store of the view it came from, for a resume after its tab is gone.
    store: Option<Retained<WKWebsiteDataStore>>,
    /// A hidden view that resumed it (its tab was gone), kept until it is over.
    helper: Option<Retained<WKWebView>>,
    /// The progress sent last.
    last: Option<(u64, Option<u64>)>,
    phase: Phase,
}

/// Every download of the engine (see the module docs).
pub(crate) struct Downloads {
    mtm: MainThreadMarker,
    setup: DownloadSetup,
    events: crate::Events,
    next: Cell<u64>,
    items: RefCell<BTreeMap<DownloadId, Item>>,
    watching: Cell<bool>,
    timer: RefCell<Option<Retained<NSTimer>>>,
    polls: Cell<u64>,
    me: RefCell<Weak<Downloads>>,
}

impl Downloads {
    pub(crate) fn new(
        mtm: MainThreadMarker,
        setup: DownloadSetup,
        events: crate::Events,
    ) -> Rc<Downloads> {
        let first = setup.first_id.0.max(1);
        let this = Rc::new(Downloads {
            mtm,
            setup,
            events,
            next: Cell::new(first),
            items: RefCell::new(BTreeMap::new()),
            watching: Cell::new(false),
            timer: RefCell::new(None),
            polls: Cell::new(0),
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

    /// `download` (of `tab`'s view; `TabId(0)` for a pending view) is ours now: it gets an id
    /// and our delegate.
    pub(crate) fn adopt(&self, download: &WKDownload, tab: TabId) {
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
                    tab,
                    download: Some(download.retain()),
                    delegate,
                    path: None,
                    resume: None,
                    store,
                    helper: None,
                    last: None,
                    phase: Phase::Running,
                },
            );
        }
        self.update_timer();
    }

    /// The path for download `id`, suggested as `suggested` (see the module docs), and
    /// `DownloadStarted`. A resumed download keeps the path it had. `None` when the folder
    /// cannot be made, or the download is not ours.
    fn decide(&self, id: DownloadId, suggested: &str, url: Option<SiteUrl>) -> Option<PathBuf> {
        let mut items = self.items.try_borrow_mut().ok()?;
        let item = items.get_mut(&id)?;
        if let Some(path) = &item.path {
            return Some(path.clone());
        }
        std::fs::create_dir_all(&self.setup.dir).ok()?;
        let path = emblem_domain::downloads::destination(&self.setup.dir, suggested, |p| {
            p.symlink_metadata().is_ok()
        });
        item.path = Some(path.clone());
        let tab = item.tab;
        drop(items);
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        (self.events)(WebEvent::DownloadStarted {
            tab,
            id,
            url,
            name,
            path: path.to_string_lossy().into_owned(),
        });
        Some(path)
    }

    fn finished(&self, id: DownloadId) {
        self.send_progress(id);
        let over = self.set_over(id, None);
        if over {
            (self.events)(WebEvent::DownloadFinished { id });
        }
        self.update_timer();
    }

    fn failed(&self, id: DownloadId, resume: Option<Retained<NSData>>) {
        let phase = self
            .items
            .try_borrow()
            .ok()
            .and_then(|items| items.get(&id).map(|i| i.phase));
        // A pause or a cancel of ours: the pause's own handler reports it.
        if phase != Some(Phase::Running) {
            return;
        }
        let resumable = resume.is_some();
        if self.set_over(id, resume) {
            (self.events)(WebEvent::DownloadFailed { id, resumable });
        }
        self.update_timer();
    }

    /// Marks `id` over (keeping `resume`, if any). `false` when it is not ours.
    fn set_over(&self, id: DownloadId, resume: Option<Retained<NSData>>) -> bool {
        let Ok(mut items) = self.items.try_borrow_mut() else {
            return false;
        };
        let Some(item) = items.get_mut(&id) else {
            return false;
        };
        item.phase = Phase::Over;
        item.download = None;
        item.helper = None;
        if resume.is_some() {
            item.resume = resume;
        }
        true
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
            item.phase = Phase::Paused;
            item.download.take()
        };
        let Some(download) = download else {
            (self.events)(WebEvent::DownloadFailed {
                id,
                resumable: false,
            });
            return;
        };
        let me = self.weak();
        let done = RcBlock::new(move |data: *mut NSData| {
            wk::guard(|| {
                // SAFETY: WebKit passes resume data or nil, alive for the call.
                let data = unsafe { Retained::retain(data) };
                let Some(me) = me.upgrade() else {
                    return;
                };
                let kept = data.is_some();
                if let Ok(mut items) = me.items.try_borrow_mut()
                    && let Some(item) = items.get_mut(&id)
                {
                    item.resume = data;
                    item.helper = None;
                }
                if !kept {
                    if let Ok(mut items) = me.items.try_borrow_mut()
                        && let Some(item) = items.get_mut(&id)
                    {
                        item.phase = Phase::Over;
                    }
                    (me.events)(WebEvent::DownloadFailed {
                        id,
                        resumable: false,
                    });
                }
            })
        });
        // SAFETY: a live download on the main thread; WebKit copies the handler and calls it
        // once.
        unsafe { download.cancel(Some(&done)) };
        self.update_timer();
    }

    /// What `ResumeDownload` needs: the resume data (taken), the tab and its data store. `None`
    /// (and `DownloadFailed {resumable: false}`) when there is no resume data.
    pub(crate) fn take_resume(
        &self,
        id: DownloadId,
    ) -> Option<(
        Retained<NSData>,
        TabId,
        Option<Retained<WKWebsiteDataStore>>,
    )> {
        let taken = self.items.try_borrow_mut().ok().and_then(|mut items| {
            let item = items.get_mut(&id)?;
            let data = item.resume.take()?;
            Some((data, item.tab, item.store.clone()))
        });
        if taken.is_none() {
            let _ = self.set_over(id, None);
            (self.events)(WebEvent::DownloadFailed {
                id,
                resumable: false,
            });
        }
        taken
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

    /// A resumed `download` is `id` again: our delegate, our item.
    fn reattach(&self, id: DownloadId, download: &WKDownload) {
        let Ok(mut items) = self.items.try_borrow_mut() else {
            return;
        };
        let Some(item) = items.get_mut(&id) else {
            return;
        };
        // SAFETY: a setter (weak property) of a live download on the main thread; the delegate
        // lives in the item.
        unsafe { download.setDelegate(Some(ProtocolObject::from_ref(&*item.delegate))) };
        if item.phase == Phase::Running {
            item.download = Some(download.retain());
        } else {
            // Cancelled while it came back.
            // SAFETY: a live download on the main thread; nil handler.
            unsafe { download.cancel(None) };
        }
        drop(items);
        self.update_timer();
    }

    /// `CancelDownload`: stopped for good, the resume data dropped.
    pub(crate) fn cancel(&self, id: DownloadId) {
        let download = self.items.try_borrow_mut().ok().and_then(|mut items| {
            let item = items.get_mut(&id)?;
            item.phase = Phase::Over;
            item.resume = None;
            item.helper = None;
            item.download.take()
        });
        if let Some(download) = download {
            // SAFETY: a live download on the main thread; nil handler.
            unsafe { download.cancel(None) };
        }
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
        // Nothing runs any more (a report was missed): no timer.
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
        (self.events)(WebEvent::DownloadProgress {
            id,
            done: numbers.0,
            total: numbers.1,
        });
    }

    /// Is the progress timer running? (Tests and diagnostics.)
    pub(crate) fn polling(&self) -> bool {
        self.timer.try_borrow().is_ok_and(|t| t.is_some())
    }

    /// How many timer ticks there were. (Tests and diagnostics.)
    pub(crate) fn polls(&self) -> u64 {
        self.polls.get()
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

/// The URL a download came from, if it is a `SiteUrl`.
fn url_of(download: &WKDownload) -> Option<SiteUrl> {
    // SAFETY: property reads of a live download on the main thread.
    let text = unsafe { download.originalRequest() }
        .and_then(|r| r.URL())
        .and_then(|u| u.absoluteString())?;
    SiteUrl::parse(&text.to_string()).ok()
}

/// WebKit's destination handler: answered once, with nil (the download is cancelled) on drop
/// if nothing answered it.
struct Destination(Option<RcBlock<dyn Fn(*mut NSURL)>>);

impl Destination {
    fn answer(&mut self, url: Option<&NSURL>) {
        if let Some(handler) = self.0.take() {
            let ptr = url.map_or(std::ptr::null_mut(), |u| std::ptr::from_ref(u).cast_mut());
            handler.call((ptr,));
        }
    }
}

impl Drop for Destination {
    fn drop(&mut self) {
        wk::guard(|| self.answer(None));
    }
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
            // Copied first: whatever happens after, `Destination`'s drop answers WebKit once.
            let mut answer = Destination(Some(handler.copy()));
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
                    .and_then(|d| emblem_domain::downloads::disposition_filename(&d.to_string()))
                    .unwrap_or_else(|| suggested.to_string());
                let path = downloads.decide(self.ivars().id, &name, url_of(download));
                let url = path
                    .as_ref()
                    .and_then(|p| p.to_str())
                    .map(|p| NSURL::fileURLWithPath(&NSString::from_str(p)));
                answer.answer(url.as_deref());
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
}
