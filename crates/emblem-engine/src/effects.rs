//! `Effect`: what a command asks the world to do. A command never does it itself: it returns
//! effects, and the engine runs them through the ports (`WebEngine::apply`) after the events
//! are applied to the state and persisted.

use std::path::PathBuf;

use emblem_primitives::{ReplyId, SiteUrl, TabId};

/// One request to the web engine (or the app). Run in the order the command returned them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Make the web view of `tab`, loading `url` when there is one. R1: only the engine does
    /// this, and only for a tab that is `Active` or `Background`.
    CreateView {
        tab: TabId,
        url: Option<SiteUrl>,
        private: bool,
    },
    /// Drop the web view of `tab`; with `snapshot`, keep a picture of the page for the tab row.
    DestroyView {
        tab: TabId,
        snapshot: bool,
    },
    /// Make the view of a sleeping `tab` again, from the state the web engine kept for it.
    RestoreView {
        tab: TabId,
    },
    Navigate {
        tab: TabId,
        url: SiteUrl,
    },
    Reload {
        tab: TabId,
    },
    Back {
        tab: TabId,
    },
    Forward {
        tab: TabId,
    },
    /// Compile and install the Shield rules: `json` is the WebKit content-blocker list and `hash`
    /// names it (a list with the same hash is not compiled twice).
    InstallRules {
        json: String,
        hash: [u8; 32],
    },
    /// Put the keyboard focus in the address field.
    FocusField,
    /// Run `script` in the page's isolated world; the answer is `WebEvent::EvalResult` with
    /// `reply`.
    Eval {
        tab: TabId,
        script: String,
        reply: ReplyId,
    },
    /// Write a picture of the page to `path`; the answer is `WebEvent::ScreenshotDone` with
    /// `reply`.
    Screenshot {
        tab: TabId,
        path: PathBuf,
        reply: ReplyId,
    },
    /// Test worlds only: kill the page's content process (`tab.crashForTest`).
    KillContentForTest {
        tab: TabId,
    },
    /// After `after_ms` milliseconds the app delivers `WebEvent::TimerFired { reply }` to the
    /// engine, which resolves the pending `Wait::Timer` reply.
    Timer {
        after_ms: u64,
        reply: ReplyId,
    },
}
