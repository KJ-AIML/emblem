//! The page tools of P3e (`Effect::Print`, `SavePage`, `Inspect`, `StopLoading`,
//! `ReloadFromOrigin`, `PauseMedia`) and the inspector capability.
//!
//! - **Print**: `printOperationWithPrintInfo:` with a copy of the shared print info (fit to the
//!   page's width, not centred: Search's), the operation's view sized to the web view's bounds
//!   (without it WebKit prints blank pages), run as a sheet on the view's window
//!   (`runOperationModalForWindow:…`, never `runOperation`, which blocks). A view in no window is
//!   `Err`, and so is a print while a print operation runs or a sheet is on the window (a second
//!   ⌘P: AppKit would raise an exception, which aborts through `msg_send`; P3e F1). No answer: the
//!   sheet is the person's.
//! - **SavePage**: `createPDFWithConfiguration:` (a default configuration: the whole page) or
//!   `createWebArchiveDataWithCompletionHandler:`; the completion writes the bytes with
//!   `write_atomically` and sends `WebEvent::PageSaved` (the bytes written, or a reason that never
//!   holds the path). Only one of the completion and the web engine's own one-shot timeout
//!   (`cmds::SAVE_TIMEOUT_MS`, on the main queue) answers (`SaveTicket`): after the timeout, or once
//!   the view is gone (the engine failed the wait then), the completion writes nothing (P3e F1).
//!   `[decided-by-agent]` the write runs on the main thread in the completion, as
//!   the screenshot's does (`snapshot`): WebKit hands the whole file over in memory already, a
//!   local write of it is one `write` call, and the event sink is the main thread's.
//! - **StopLoading**: `stopLoading`. WebKit ends the load in flight with `NSURLErrorCancelled`,
//!   which the delegate turns into the one `LoadFinished` of that load (`delegates::Loads`: the
//!   latest navigation's cancel ends it, an older one's is ignored). Measured by the live suite
//!   (`stop_loading_ends_the_load_once`, macOS 27.2): after the commit of a page that never
//!   finishes sending, and during a provisional load that gets no answer, exactly one
//!   `LoadFinished`; on a view that is not loading, none. A stop right after `loadRequest`,
//!   before WebKit starts the navigation, gets no report at all from WebKit (`isLoading` stays
//!   YES), so the delegate ends it itself (`Delegate::stopped`: `Loads::cancelled_unstarted`, as
//!   for a policy cancel): exactly one `LoadFinished` there too.
//! - **ReloadFromOrigin**: `reloadFromOrigin`, a load like `Reload` (`View::started`: `nil` is a
//!   `LoadFinished` at once).
//! - **PauseMedia**: `pauseAllMediaPlaybackWithCompletionHandler:` (public, macOS 12+; asked with
//!   `respondsToSelector:` first).
//! - **Inspect**: the Web Inspector through the SPI in `spi` (each selector asked first). Never for
//!   a private tab or a reading view. Developer extras are turned on for the one view the person
//!   inspects, just before the inspector is shown; `isInspectable` is never set (it would let
//!   Safari's Develop menu reach every page). Inspector: close it when it is up, else show it;
//!   console: `showConsole`; element: show it if it is not up, then `toggleElementSelection`.
//!   Developer extras go off again when the inspector closes (the close here, and the UI
//!   delegate's `_webView:willCloseLocalInspector:` for any other close), and for every view on
//!   `Effect::InspectorOff` (the flag went off), so "Inspect Element" never outlives them (P3e F1).
//!   The inspector must never dock into the page's slot: GPUI lays the page view out and knows
//!   nothing of a sibling, and a docked inspector shrinks the page view (measured on macOS 27.2: to
//!   150 of its 600 points, its `WKInspectorWKWebView` beside the page in the same superview). So
//!   before any of them the inspector is told to `detach` (when it answers it), and it gets an
//!   `InspectorDetacher` as its delegate, whose `inspectorFrontendLoaded:` (WebKit's
//!   `_WKInspectorDelegate`, called each time the inspector's page has loaded) sends `detach`
//!   again. Measured: a `detach` before the first `show` is enough for a fresh inspector, but
//!   WebKit remembers a docked one, and after a dock, a close and a reopen only the delegate's
//!   `detach` undocks it (`inspector_opens_for_one_view_and_never_for_a_private_one`). Between the
//!   show and its page's load the inspector may sit docked for that moment.

#![allow(unsafe_code)]

use std::cell::Cell;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};
use std::time::Duration;

use block2::RcBlock;
use emblem_engine::{InspectPanel, SaveKind, WebError, WebEvent, cmds};
use emblem_primitives::{ReplyId, TabId};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{NSPrintInfo, NSPrintOperation, NSPrintingPaginationMode};
use objc2_foundation::{NSData, NSError};
use objc2_web_kit::WKPDFConfiguration;

use crate::spi::InspectorCall;
use crate::{WkEngine, spi, wk};

/// Does this WebKit have the Web Inspector (`-[WKWebView _inspector]`)? `Capabilities::inspector`.
pub(crate) fn has_inspector() -> bool {
    spi::has_inspector()
}

thread_local! {
    /// Numbers the temporary files of saves, so two saves into one folder at once never share one.
    static NEXT_TEMP: Cell<u64> = const { Cell::new(0) };
}

define_class!(
    // SAFETY: NSObject is a valid superclass with no subclassing rules; no ivars; main thread only.
    // The one method has the signature WebKit's `_WKInspectorDelegate` declares
    // (`- (void)inspectorFrontendLoaded:(_WKInspector *)inspector`, optional).
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "EmblemWkInspectorDetacher"]
    pub(crate) struct InspectorDetacher;

    // SAFETY: NSObjectProtocol has no requirements beyond being an NSObject.
    unsafe impl NSObjectProtocol for InspectorDetacher {}

    impl InspectorDetacher {
        // SAFETY: `- inspectorFrontendLoaded:` of `_WKInspectorDelegate`: one object argument (the
        // inspector), no answer; WebKit calls it on the main thread.
        #[unsafe(method(inspectorFrontendLoaded:))]
        fn frontend_loaded(&self, inspector: &AnyObject) {
            wk::guard(|| {
                spi::inspector_send(inspector, InspectorCall::Detach);
            });
        }
    }
);

impl InspectorDetacher {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSObject's `init` on a freshly allocated object.
        unsafe { msg_send![super(this), init] }
    }
}

thread_local! {
    /// The one inspector delegate (`_WKInspector` keeps its delegate weakly): made on the first
    /// inspect, kept for the life of the main thread. No timer, no observer: WebKit calls it once
    /// per inspector page load.
    static DETACHER: std::cell::OnceCell<Retained<InspectorDetacher>> = const { std::cell::OnceCell::new() };
}

/// Sets the shared `InspectorDetacher` as `inspector`'s delegate (when it answers `setDelegate:`),
/// so the inspector detaches as soon as its page has loaded, whatever WebKit remembered.
fn detach_when_loaded(mtm: MainThreadMarker, inspector: &AnyObject) {
    DETACHER.with(|cell| {
        let detacher = cell.get_or_init(|| InspectorDetacher::new(mtm));
        spi::set_inspector_delegate(inspector, detacher);
    });
}

/// Why a save did not write its file: words for the person, never the path (it may name their
/// folders, and the reply can reach a log).
fn reason(e: &io::Error) -> String {
    match e.kind() {
        io::ErrorKind::NotFound => "the folder is not there".to_owned(),
        io::ErrorKind::PermissionDenied => "the folder cannot be written to".to_owned(),
        io::ErrorKind::StorageFull => "the disk is full".to_owned(),
        _ => format!("the file could not be written ({})", e.kind()),
    }
}

/// Writes `bytes` to `path`, atomically, and answers how many were written:
/// - `path` must be absolute and name a file in a folder that is there (a folder reached through
///   a link is followed: the person chose it in the panel, and `/tmp` is one on macOS);
/// - what is at `path` now must be nothing or a regular file: a link (dangling or not), a folder
///   or anything else is refused and left as it is;
/// - the bytes go to a new file `.emblem-save.<pid>.<n>.tmp` in the same folder, opened with
///   `O_CREAT | O_EXCL | O_NOFOLLOW` (a file this call made), synced to the disk (`sync_all`), and
///   then `rename`d onto `path`, which replaces the directory entry and never writes into what was
///   there (a hard link to a file elsewhere leaves that file as it was). On a failure after the
///   open the temporary file is removed; one that was there before (the open failed) is not this
///   call's and is left alone.
///
/// The error is a reason for the person (`reason`), never the path.
pub(crate) fn write_atomically(path: &Path, bytes: &[u8]) -> Result<u64, String> {
    if !path.is_absolute() {
        return Err("the path is not absolute".to_owned());
    }
    let (Some(folder), Some(_name)) = (path.parent(), path.file_name()) else {
        return Err("the path names no file".to_owned());
    };
    match fs::metadata(folder) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err("the folder is not a folder".to_owned()),
        Err(e) => return Err(reason(&e)),
    }
    match fs::symlink_metadata(path) {
        Ok(there) if !there.file_type().is_file() => {
            return Err("a link or a folder is in the way".to_owned());
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(reason(&e)),
    }
    let tmp = next_temp(folder);
    // Made by this call (`O_EXCL`): only then is it this call's to remove. One that was there
    // already (a crashed run's, with a reused pid) is left alone, and the save fails.
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(&tmp)
    {
        Ok(file) => file,
        Err(e) => return Err(reason(&e)),
    };
    // On the disk before the rename replaces the person's file: a power cut after it leaves the
    // new file whole, never an empty one where the old one was.
    let written = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| fs::rename(&tmp, path));
    drop(file);
    if let Err(e) = written {
        let _cleanup = fs::remove_file(&tmp);
        return Err(reason(&e));
    }
    Ok(u64::try_from(bytes.len()).unwrap_or(u64::MAX))
}

/// The next temporary file of a save in `folder`: `.emblem-save.<pid>.<n>.tmp`, `n` counting up
/// (`NEXT_TEMP`), so two saves into one folder never share one.
fn next_temp(folder: &Path) -> PathBuf {
    let n = NEXT_TEMP.with(|next| {
        let n = next.get();
        next.set(n.wrapping_add(1));
        n
    });
    folder.join(format!(".emblem-save.{}.{n}.tmp", std::process::id()))
}

/// One save's right to answer (P3e F1, PT-3): the first of WebKit's completion and the web
/// engine's own timeout (`cmds::SAVE_TIMEOUT_MS`) to `claim` it answers, and the other does
/// nothing. A view that is gone (closed, asleep) claims nothing: the engine has failed the wait
/// already. Both run on the main thread, so the claim is never raced. The completion writes the
/// file only once it holds the claim, so a save the timeout answered never writes.
#[derive(Clone)]
pub(crate) struct SaveTicket {
    settled: Rc<Cell<bool>>,
    view: Weak<()>,
}

impl SaveTicket {
    /// A ticket for a save of the view whose liveness token is `view` (`View::life`).
    pub(crate) fn new(view: &Rc<()>) -> SaveTicket {
        SaveTicket {
            settled: Rc::new(Cell::new(false)),
            view: Rc::downgrade(view),
        }
    }

    /// `true` once, for the first caller, while the view is there; `false` ever after.
    pub(crate) fn claim(&self) -> bool {
        let first = !self.settled.replace(true);
        first && self.view.strong_count() > 0
    }
}

/// Why a print is refused now: a print operation already runs, or a sheet is already on the
/// window (a second ⌘P while the print sheet is up). AppKit raises an exception for a second
/// operation, and an exception through `msg_send` aborts (R5), so it is never started.
fn print_refused(operation_running: bool, sheet_up: bool) -> Option<&'static str> {
    if operation_running {
        Some("a print sheet is already open")
    } else if sheet_up {
        Some("a sheet is already open on the window")
    } else {
        None
    }
}

impl WkEngine {
    /// `Effect::Print`: the print operation of the tab's view, as a sheet on its window.
    pub(crate) fn print_page(&mut self, tab: TabId) -> Result<(), WebError> {
        let view = self.view(tab)?;
        let window = view
            .web
            .window()
            .ok_or_else(|| WebError::new("the page is not in a window"))?;
        let running = NSPrintOperation::currentOperation(self.mtm).is_some();
        if let Some(why) = print_refused(running, window.attachedSheet().is_some()) {
            return Err(WebError::new(why));
        }
        let shared = NSPrintInfo::sharedPrintInfo();
        // SAFETY: `copy` on an `NSPrintInfo` (it conforms to `NSCopying`) returns a new, owned
        // `NSPrintInfo`; main thread.
        let info: Retained<NSPrintInfo> = unsafe { msg_send![&shared, copy] };
        info.setHorizontalPagination(NSPrintingPaginationMode::Fit);
        info.setHorizontallyCentered(false);
        // SAFETY: a live view and print info on the main thread; WebKit returns a new operation.
        let operation = unsafe { view.web.printOperationWithPrintInfo(&info) };
        if let Some(printed) = operation.view() {
            printed.setFrame(view.web.bounds());
        }
        // SAFETY: a live operation and window on the main thread; no delegate, no selector and no
        // context (nothing is called back); the sheet keeps the operation until it ends.
        unsafe {
            operation.runOperationModalForWindow_delegate_didRunSelector_contextInfo(
                &window,
                None,
                None,
                std::ptr::null_mut(),
            );
        }
        Ok(())
    }

    /// `Effect::SavePage`: the PDF or web archive of the tab's page, written atomically to `path`;
    /// `WebEvent::PageSaved` with `reply`.
    pub(crate) fn save_page(
        &mut self,
        tab: TabId,
        kind: SaveKind,
        path: &str,
        reply: ReplyId,
    ) -> Result<(), WebError> {
        let view = self.view(tab)?;
        let path = PathBuf::from(path);
        if !path.is_absolute() {
            return Err(WebError::new("a page is saved to an absolute path only"));
        }
        let events = Rc::clone(&self.events);
        let ticket = SaveTicket::new(&view.life);
        let late = ticket.clone();
        let done = RcBlock::new(move |data: *mut NSData, error: *mut NSError| {
            wk::guard(|| {
                // Answered already (the timeout) or the view went: nothing is written.
                if !ticket.claim() {
                    return;
                }
                // SAFETY: WebKit passes valid data or nil, alive for the call.
                let data = unsafe { data.as_ref() };
                let value = match data {
                    Some(data) if error.is_null() => write_atomically(&path, &data.to_vec()),
                    _ => Err("WebKit could not make the file of the page".to_owned()),
                };
                events(WebEvent::PageSaved { reply, value });
            });
        });
        // The web engine's own timeout: one one-shot on the main queue per save (a person's
        // action), never repeating. After it the completion writes nothing.
        let timeout_events = Rc::clone(&self.events);
        let timeout = dispatch2::MainThreadBound::new(
            move || {
                if late.claim() {
                    timeout_events(WebEvent::PageSaved {
                        reply,
                        value: Err("WebKit took too long to make the file of the page".to_owned()),
                    });
                }
            },
            self.mtm,
        );
        let after = Duration::from_millis(cmds::SAVE_TIMEOUT_MS);
        if let Ok(when) = dispatch2::DispatchTime::try_from(after) {
            let _queued = dispatch2::DispatchQueue::main().after(when, move || {
                wk::guard(|| {
                    if let Some(mtm) = MainThreadMarker::new() {
                        (timeout.into_inner(mtm))();
                    }
                });
            });
        }
        match kind {
            SaveKind::Pdf => {
                // SAFETY: a fresh default configuration (the whole page) on the main thread.
                let config = unsafe { WKPDFConfiguration::new(self.mtm) };
                // SAFETY: a live view, configuration and handler on the main thread; WebKit copies
                // the handler and calls it once.
                unsafe {
                    view.web
                        .createPDFWithConfiguration_completionHandler(Some(&config), &done);
                }
            }
            SaveKind::WebArchive => {
                // SAFETY: a live view and handler on the main thread; WebKit copies the handler and
                // calls it once.
                unsafe { view.web.createWebArchiveDataWithCompletionHandler(&done) };
            }
        }
        Ok(())
    }

    /// `Effect::Inspect`: `panel` of the inspector for the tab's view (never a private tab's).
    pub(crate) fn inspect(&mut self, tab: TabId, panel: InspectPanel) -> Result<(), WebError> {
        let view = self.view(tab)?;
        if view.private_store.is_some() {
            return Err(WebError::new("a private tab is never inspected"));
        }
        if view.reader {
            return Err(WebError::new("a reading view is not inspected"));
        }
        let inspector = spi::inspector(&view.web)
            .ok_or_else(|| WebError::new("this WebKit has no Web Inspector"))?;
        let visible = spi::inspector_ask(&inspector, InspectorCall::IsVisible) == Some(true);
        if panel == InspectPanel::Inspector && visible {
            spi::inspector_send(&inspector, InspectorCall::Close);
            // "Inspect Element" leaves the page's menu with the inspector (P3e F1, PT-4; the
            // delegate's `_webView:willCloseLocalInspector:` does the same for any other close).
            spi::developer_extras(&view.web, false);
            return Ok(());
        }
        spi::developer_extras(&view.web, true);
        // Detached before it shows, so it opens in a window of its own and never docks into the
        // page's slot (measured: a `detach` sent right after `show` comes too early and the
        // inspector docks, shrinking the page view to a quarter of its height).
        spi::inspector_send(&inspector, InspectorCall::Detach);
        detach_when_loaded(self.mtm, &inspector);
        match panel {
            InspectPanel::Inspector => {
                spi::inspector_send(&inspector, InspectorCall::Show);
            }
            InspectPanel::Console => {
                // Shown first when it is not up: after developer extras were off (a close turns
                // them off), `showConsole` alone opens nothing (measured, macOS 27.2).
                if !visible {
                    spi::inspector_send(&inspector, InspectorCall::Show);
                }
                spi::inspector_send(&inspector, InspectorCall::ShowConsole);
            }
            InspectPanel::Element => {
                if !visible {
                    spi::inspector_send(&inspector, InspectorCall::Show);
                }
                spi::inspector_send(&inspector, InspectorCall::ToggleElementSelection);
            }
        }
        Ok(())
    }

    /// `Effect::InspectorOff` (the flag `web_inspector` went off): every view's inspector that
    /// is up is closed, and every view's developer extras go off, so no page's menu keeps
    /// "Inspect Element" (R6; P3e F1, PT-4). A view that never had them is left as it is.
    pub(crate) fn inspectors_off(&mut self) {
        for view in self.views.values() {
            if spi::developer_extras_on(&view.web) != Some(true) {
                continue;
            }
            if let Some(inspector) = spi::inspector(&view.web)
                && spi::inspector_ask(&inspector, InspectorCall::IsVisible) == Some(true)
            {
                spi::inspector_send(&inspector, InspectorCall::Close);
            }
            spi::developer_extras(&view.web, false);
        }
    }

    /// `Effect::StopLoading`: `stopLoading`; WebKit's cancel of the load in flight is its one
    /// `LoadFinished` (see the module docs).
    pub(crate) fn stop_loading(&mut self, tab: TabId) -> Result<(), WebError> {
        let view = self.view(tab)?;
        // SAFETY: a call on a live view on the main thread.
        unsafe { view.web.stopLoading() };
        view.delegate.stopped();
        Ok(())
    }

    /// `Effect::ReloadFromOrigin`: `reloadFromOrigin`, a load like `Reload`.
    pub(crate) fn reload_from_origin(&mut self, tab: TabId) -> Result<(), WebError> {
        let view = self.view_for_load(tab)?;
        // SAFETY: reloading a live view on the main thread (`nil`: nothing to reload).
        let nav = unsafe { view.web.reloadFromOrigin() };
        view.started(nav);
        Ok(())
    }

    /// `Effect::PauseMedia`: `pauseAllMediaPlaybackWithCompletionHandler:`.
    pub(crate) fn pause_media(&mut self, tab: TabId) -> Result<(), WebError> {
        let view = self.view(tab)?;
        if !view
            .web
            .respondsToSelector(sel!(pauseAllMediaPlaybackWithCompletionHandler:))
        {
            return Err(WebError::new("this WebKit cannot pause a page's media"));
        }
        // SAFETY: the view answers the selector (checked above); a nil handler is allowed; main
        // thread.
        unsafe { view.web.pauseAllMediaPlaybackWithCompletionHandler(None) };
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn only_entries(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn writes_and_replaces_a_file_and_leaves_no_temp() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Page.pdf");
        assert_eq!(write_atomically(&path, b"%PDF-1"), Ok(6));
        assert_eq!(write_atomically(&path, b"%PDF-22"), Ok(7));
        assert_eq!(fs::read(&path).unwrap(), b"%PDF-22");
        assert_eq!(only_entries(dir.path()), ["Page.pdf"]);
    }

    #[test]
    fn refuses_a_link_and_leaves_its_target_alone() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        fs::write(&target, b"keep").unwrap();
        let link = dir.path().join("x.pdf");
        symlink(&target, &link).unwrap();
        let got = write_atomically(&link, b"evil");
        assert!(got.is_err());
        assert_eq!(fs::read(&target).unwrap(), b"keep");
        // A dangling link too.
        let missing = dir.path().join("missing.txt");
        let dangling = dir.path().join("y.pdf");
        symlink(&missing, &dangling).unwrap();
        assert!(write_atomically(&dangling, b"evil").is_err());
        assert!(!missing.exists());
        assert_eq!(only_entries(dir.path()), ["target.txt", "x.pdf", "y.pdf"]);
    }

    #[test]
    fn refuses_a_folder_a_missing_folder_and_a_relative_path_without_naming_them() {
        let dir = tempfile::tempdir().unwrap();
        let folder = dir.path().join("d.pdf");
        fs::create_dir(&folder).unwrap();
        let why = write_atomically(&folder, b"x").unwrap_err();
        assert!(!why.contains("d.pdf"), "{why}");
        assert!(folder.is_dir());
        let gone = dir.path().join("gone").join("a.pdf");
        let why = write_atomically(&gone, b"x").unwrap_err();
        assert_eq!(why, "the folder is not there");
        assert!(!why.contains(&*dir.path().to_string_lossy()));
        assert!(write_atomically(Path::new("a.pdf"), b"x").is_err());
        assert_eq!(only_entries(dir.path()), ["d.pdf"]);
    }

    #[test]
    fn does_not_write_through_a_hard_link() {
        let dir = tempfile::tempdir().unwrap();
        let outside = dir.path().join("outside.txt");
        fs::write(&outside, b"keep").unwrap();
        let saved = dir.path().join("a.webarchive");
        fs::hard_link(&outside, &saved).unwrap();
        assert_eq!(write_atomically(&saved, b"bplist00"), Ok(8));
        assert_eq!(fs::read(&outside).unwrap(), b"keep");
        assert_eq!(fs::read(&saved).unwrap(), b"bplist00");
    }

    #[test]
    fn a_folder_reached_through_a_link_is_followed() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("real");
        fs::create_dir(&real).unwrap();
        symlink(&real, dir.path().join("via")).unwrap();
        let path = dir.path().join("via").join("a.pdf");
        assert_eq!(write_atomically(&path, b"x"), Ok(1));
        assert_eq!(fs::read(real.join("a.pdf")).unwrap(), b"x");
    }

    #[test]
    fn two_saves_into_one_folder_use_two_temp_files() {
        let a = NEXT_TEMP.with(Cell::get);
        let dir = tempfile::tempdir().unwrap();
        write_atomically(&dir.path().join("1.pdf"), b"1").unwrap();
        write_atomically(&dir.path().join("2.pdf"), b"2").unwrap();
        assert_eq!(NEXT_TEMP.with(Cell::get), a + 2);
        // P3e F1 (PT-10): the names differ, not only the counter.
        let one = next_temp(dir.path());
        let two = next_temp(dir.path());
        assert_ne!(one, two);
        assert_eq!(one.parent(), Some(dir.path()), "in the same folder");
    }

    /// P3e F1 (PT-7): a temporary file this call did not make (a crashed run's, with a reused pid)
    /// is left where it is, and the save fails without touching the file at the path.
    #[test]
    fn a_temp_file_that_is_there_already_is_not_removed() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Report.pdf");
        fs::write(&path, b"old").unwrap();
        let n = NEXT_TEMP.with(Cell::get);
        let stale = dir
            .path()
            .join(format!(".emblem-save.{}.{n}.tmp", std::process::id()));
        fs::write(&stale, b"a crashed run's").unwrap();
        assert!(write_atomically(&path, b"new").is_err());
        assert_eq!(fs::read(&stale).unwrap(), b"a crashed run's");
        assert_eq!(fs::read(&path).unwrap(), b"old");
    }

    /// P3e F1 (PT-3): the completion and the timeout claim a save once between them, and a view
    /// that went claims nothing.
    #[test]
    fn a_save_is_answered_once_and_never_after_its_view_went() {
        let view = Rc::new(());
        let ticket = SaveTicket::new(&view);
        let timeout = ticket.clone();
        assert!(timeout.claim(), "the timeout answers first");
        assert!(!ticket.claim(), "so the completion writes nothing");
        let ticket = SaveTicket::new(&view);
        assert!(ticket.clone().claim(), "the completion first");
        assert!(!ticket.claim(), "and the timeout says nothing");
        let ticket = SaveTicket::new(&view);
        drop(view);
        assert!(!ticket.claim(), "the view went: nothing is written");
    }

    /// P3e F1 (PT-2): a second print while one runs, or while a sheet is up, is refused in words.
    #[test]
    fn a_second_print_is_refused_while_one_is_up() {
        assert_eq!(print_refused(false, false), None);
        assert_eq!(
            print_refused(true, false),
            Some("a print sheet is already open")
        );
        assert!(print_refused(false, true).is_some());
        assert!(print_refused(true, true).is_some());
    }
}
