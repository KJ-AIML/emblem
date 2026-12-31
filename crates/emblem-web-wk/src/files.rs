//! A page asks for a file (`<input type="file">`, "Upload photo"): the system's file window.
//!
//! WebKit on macOS shows no file window of its own. It asks the UI delegate
//! (`webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:`), and without that
//! method the page hears "cancelled" at once: up to 0.1.16 every upload button of every site did
//! nothing. `Delegate` hands the request to its `Picker`, which shows an `NSOpenPanel` as a sheet
//! on the window the page is in, and gives WebKit the files the person picked. WebKit itself lets
//! the page's process read those files and no others; nothing here opens or reads one.
//!
//! - **What the page may ask:** several files (`multiple`), or folders (`webkitdirectory`: folders
//!   and no files, as in Chrome). What it says about types (`accept`) is not in WebKit's public
//!   parameters, so every file can be picked; the page still checks what it gets.
//! - **Only where the person can see it** (`shown`): a page in no window, in a window that is not on
//!   screen, or behind another tab gets "cancelled", as before. One window per page at a time.
//! - **Not for an agent** (`agents_click`): an agent's click counts as a real one for WebKit, so
//!   its click on an upload button would put a file window in front of the person. For
//!   `AGENT_CLICK` after an agent acted in the page the answer stays "cancelled", as it has always
//!   been; giving an agent a file is ADR-014, which is not accepted. `[decided-by-agent]`
//! - **The page goes, the file window goes** (`Picker::close`): when the page commits a new page,
//!   its process dies, or the view is taken away.
//!
//! **Exactly once.** WebKit throws when its handler is called twice or released without a call
//! (`dialog` has the same rule). `Answer` holds it: the files, or "cancelled" when it is dropped,
//! whatever happened in between.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use emblem_engine::cmds::AgentAction;
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSModalResponse, NSModalResponseOK, NSOpenPanel};
use objc2_foundation::{NSArray, NSURL};
use objc2_web_kit::WKWebView;

use crate::wk;

/// How long after an agent acted in a page a request for a file counts as the agent's. A page may
/// ask some time after the click (it asks its server first); WebKit takes a click as the reason for
/// a file window for a few seconds.
const AGENT_CLICK: Duration = Duration::from_secs(5);

/// WebKit's completion handler for one request.
pub(crate) type FilesDone = RcBlock<dyn Fn(*mut NSArray<NSURL>)>;

/// The handler of one request, called exactly once: with the files (`give`), or with nil
/// ("cancelled") when it is dropped.
pub(crate) struct Answer(Option<FilesDone>);

impl Answer {
    pub(crate) fn new(done: FilesDone) -> Answer {
        Answer(Some(done))
    }

    /// The files the person picked. None picked is a cancel.
    fn give(mut self, urls: &Retained<NSArray<NSURL>>) {
        if urls.is_empty() {
            return;
        }
        if let Some(done) = self.0.take() {
            done.call((Retained::as_ptr(urls).cast_mut(),));
        }
    }
}

impl Drop for Answer {
    fn drop(&mut self) {
        if let Some(done) = self.0.take() {
            wk::guard(|| done.call((std::ptr::null_mut(),)));
        }
    }
}

/// What a page asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Wanted {
    /// More than one (`multiple`).
    pub(crate) several: bool,
    /// Folders, not files (`webkitdirectory`).
    pub(crate) folders: bool,
}

/// The file window of one view, when it is up.
#[derive(Default)]
pub(crate) struct Picker {
    open: Rc<RefCell<Option<Retained<NSOpenPanel>>>>,
    /// When an agent last did something in the page that can press a button.
    agent: Cell<Option<Instant>>,
}

impl Picker {
    /// An agent is about to do `action` in the page.
    pub(crate) fn agent_acts(&self, action: AgentAction) {
        if can_press(action) {
            self.agent.set(Some(Instant::now()));
        }
    }

    /// Shows the file window for the page in `web`, on its window. `answer` gets what the person
    /// picks, or is dropped (a cancel) when no window can be shown.
    pub(crate) fn ask(&self, web: &WKWebView, wanted: Wanted, answer: Answer) {
        if agents_click(self.agent.get(), Instant::now()) || !shown(web) {
            return;
        }
        let (Some(window), Some(mtm)) = (web.window(), MainThreadMarker::new()) else {
            return;
        };
        let panel = NSOpenPanel::openPanel(mtm);
        panel.setAllowsMultipleSelection(wanted.several);
        panel.setCanChooseFiles(!wanted.folders);
        panel.setCanChooseDirectories(wanted.folders);
        match self.open.try_borrow_mut() {
            Ok(mut open) if open.is_none() => *open = Some(panel.clone()),
            _ => return,
        }
        let picked = panel.clone();
        let open = Rc::clone(&self.open);
        let answer = RefCell::new(Some(answer));
        let handler = RcBlock::new(move |response: NSModalResponse| {
            wk::guard(|| {
                if let Ok(mut open) = open.try_borrow_mut() {
                    *open = None;
                }
                let answer = answer.try_borrow_mut().ok().and_then(|mut a| a.take());
                if let (true, Some(answer)) = (response == NSModalResponseOK, answer) {
                    answer.give(&picked.URLs());
                }
            });
        });
        panel.beginSheetModalForWindow_completionHandler(&window, &handler);
    }

    /// The page the file window is for is gone: so is the window, as if the person cancelled it.
    pub(crate) fn close(&self) {
        // Taken first: the panel's handler empties the slot too.
        let panel = self
            .open
            .try_borrow_mut()
            .ok()
            .and_then(|mut open| open.take());
        if let Some(panel) = panel {
            // SAFETY: the panel's own Cancel action, on the main thread; it takes any sender or nil.
            unsafe { panel.cancel(None) };
        }
    }
}

/// Can `action` press something in the page? `Check` clicks, and a `Fill` or a `Select` runs the
/// page's own handlers.
fn can_press(action: AgentAction) -> bool {
    !matches!(
        action,
        AgentAction::Hover | AgentAction::Scroll | AgentAction::Focus
    )
}

/// Is a request at `now` the agent's, who last acted at `acted`?
fn agents_click(acted: Option<Instant>, now: Instant) -> bool {
    acted.is_some_and(|at| now.saturating_duration_since(at) < AGENT_CLICK)
}

/// Is the page on the screen: in a window that shows, and not hidden behind another tab?
fn shown(web: &WKWebView) -> bool {
    web.window().is_some_and(|window| window.isVisible()) && !web.isHiddenOrHasHiddenAncestor()
}

#[cfg(test)]
mod tests {
    use super::*;
    use objc2_foundation::NSString;

    type Heard = Rc<RefCell<Vec<Option<usize>>>>;

    /// A handler as WebKit's: records nil as `None` and files as their number.
    fn handler() -> (FilesDone, Heard) {
        let heard: Heard = Rc::default();
        let into = Rc::clone(&heard);
        let done = RcBlock::new(move |urls: *mut NSArray<NSURL>| {
            wk::guard(|| {
                // SAFETY: nil, or the live array `Answer::give` was given.
                let files = unsafe { urls.as_ref() }.map(NSArray::len);
                into.borrow_mut().push(files);
            });
        });
        (done, heard)
    }

    fn urls(paths: &[&str]) -> Retained<NSArray<NSURL>> {
        let urls: Vec<_> = paths
            .iter()
            .map(|p| NSURL::fileURLWithPath(&NSString::from_str(p)))
            .collect();
        NSArray::from_retained_slice(&urls)
    }

    #[test]
    fn picked_files_are_given_once() {
        let (done, heard) = handler();
        Answer::new(done).give(&urls(&["/tmp/a.png", "/tmp/b.png"]));
        assert_eq!(*heard.borrow(), [Some(2)]);
    }

    #[test]
    fn an_answer_that_is_dropped_or_empty_is_a_cancel_once() {
        let (done, heard) = handler();
        drop(Answer::new(done));
        assert_eq!(*heard.borrow(), [None]);
        let (done, heard) = handler();
        Answer::new(done).give(&urls(&[]));
        assert_eq!(*heard.borrow(), [None]);
    }

    #[test]
    fn a_request_soon_after_an_agent_acted_is_the_agents() {
        let at = Instant::now();
        assert!(!agents_click(None, at));
        assert!(agents_click(Some(at), at));
        assert!(agents_click(Some(at), at + Duration::from_millis(4_999)));
        assert!(!agents_click(Some(at), at + AGENT_CLICK));
    }

    #[test]
    fn only_what_can_press_a_button_counts_as_an_agents_click() {
        for (action, presses) in [
            (AgentAction::Click, true),
            (AgentAction::Dblclick, true),
            (AgentAction::Press, true),
            (AgentAction::Check, true),
            (AgentAction::Fill, true),
            (AgentAction::Select, true),
            (AgentAction::Hover, false),
            (AgentAction::Scroll, false),
            (AgentAction::Focus, false),
        ] {
            let picker = Picker::default();
            picker.agent_acts(action);
            assert_eq!(picker.agent.get().is_some(), presses, "{action:?}");
        }
    }
}
