//! `Effect`: what a command asks the world to do. A command never does it itself: it returns
//! effects, and the engine runs them through the ports (`WebEngine::apply`) after the events
//! are applied to the state and persisted.

use emblem_domain::IconKey;
use emblem_primitives::{ReplyId, SiteUrl, TabId};

/// One request to the web engine (or the app). Run in the order the command returned them.
///
/// **Loads.** `Navigate`, `Reload`, `Back`, `Forward`, `CreateView` with a URL and `RestoreView`
/// start a page load. When the web engine accepts one, the engine marks the tab loading
/// (`Event::TabLoading`, `Tab::loading`), and the web engine must end it: `WebEvent::LoadFinished`
/// when the page has loaded (also for a load that fails, or a history move that goes nowhere), or
/// `ContentCrashed`. Until then `tab.wait` waits for it.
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
    /// (the SHA-256 of that JSON, `shield::content_rules_hash`) names it, so a list with the same
    /// hash is not compiled twice. The rule list's identifier is `shield::rule_list_id(&hash)`
    /// (`emblem-shield-v1-<first 16 hex digits of the hash>`). The JSON is never `[]`: WebKit
    /// refuses a list with no rules, so the commands send `RemoveRules` instead.
    InstallRules {
        json: String,
        hash: [u8; 32],
    },
    /// Take the Shield rules off every page: the Shield is off, or there is nothing to block.
    /// Whatever list was installed before is removed; with none installed it does nothing.
    RemoveRules,
    /// Put the keyboard focus in the address field.
    FocusField,
    /// Run `script` in the page's isolated world; the answer is `WebEvent::EvalResult` with
    /// `reply`.
    Eval {
        tab: TabId,
        script: String,
        reply: ReplyId,
    },
    /// Write a picture of the page to the file `name` and answer `WebEvent::ScreenshotDone` with
    /// `reply`. `name` is a file name only (`page.screenshot` checks it: 1 to 64 of
    /// `[A-Za-z0-9._-]`, ending in `.png`, not starting with a dot), never a path. The web engine
    /// writes it to `<world folder>/screenshots/<name>`: it creates the folder if it is not
    /// there, opens the file with `O_NOFOLLOW` (a link is refused, not followed), and writes only
    /// a regular file (it replaces one that is there, and refuses anything else). So a script can
    /// never make the browser write outside that folder, whatever it sends. The script socket's
    /// client (`emblem-bench`) copies the file where the person asked.
    Screenshot {
        tab: TabId,
        name: String,
        reply: ReplyId,
    },
    /// Test worlds only: kill the page's content process (`tab.crashForTest`).
    KillContentForTest {
        tab: TabId,
    },
    /// Test worlds only: resize the browser window's content to `width` × `height` points
    /// (`window.resizeForTest`). The app does it; the web engine has nothing to do.
    ResizeWindowForTest {
        width: u32,
        height: u32,
    },
    /// After `after_ms` milliseconds the app delivers `WebEvent::TimerFired { reply }` to the
    /// engine, which resolves the pending `Wait::Timer` reply.
    Timer {
        after_ms: u64,
        reply: ReplyId,
    },
    /// Fetch the icon of the site `key` from `url` (R2: through `emblem-net`, purpose `Favicon`,
    /// which refuses any URL that is not in `declared`: the links the page declared, and its own
    /// `/favicon.ico`). The app does it, off the main thread, and answers
    /// `WebEvent::IconFetched { key, png }` (`png: None` when nothing usable came). Only for a tab
    /// that is not private, and only for a site the state has no icon for (`tab.webEvent`).
    FetchIcon {
        key: IconKey,
        url: SiteUrl,
        declared: Vec<SiteUrl>,
    },
}
