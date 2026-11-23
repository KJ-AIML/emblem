//! The page tools of P3e (`Effect::Print`, `SavePage`, `Inspect`, `StopLoading`,
//! `ReloadFromOrigin`, `PauseMedia`) and the inspector capability.
//!
//! Stream A of P3e builds these; the skeleton answers `Err("not built yet")` for each effect and
//! reports no inspector. No `unsafe` here until then.

use emblem_engine::{InspectPanel, SaveKind, WebError};
use emblem_primitives::{ReplyId, TabId};

use crate::WkEngine;

/// What a page tool of the skeleton answers.
fn not_built_yet() -> Result<(), WebError> {
    Err(WebError::new("not built yet"))
}

/// Does this WebKit have the Web Inspector (`-[WKWebView _inspector]`)? `Capabilities::inspector`.
///
/// The skeleton says no, so `page.inspect` stays `Unavailable`.
pub(crate) fn has_inspector() -> bool {
    false
}

impl WkEngine {
    /// `Effect::Print`: the print operation of the tab's view, as a sheet on its window.
    pub(crate) fn print_page(&mut self, tab: TabId) -> Result<(), WebError> {
        let _ = tab;
        not_built_yet()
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
        let _ = (tab, kind, path, reply);
        not_built_yet()
    }

    /// `Effect::Inspect`: `panel` of the inspector for the tab's view (never a private tab's).
    pub(crate) fn inspect(&mut self, tab: TabId, panel: InspectPanel) -> Result<(), WebError> {
        let _ = (tab, panel);
        not_built_yet()
    }

    /// `Effect::StopLoading`: `stopLoading`, and the load always ends with `LoadFinished`.
    pub(crate) fn stop_loading(&mut self, tab: TabId) -> Result<(), WebError> {
        let _ = tab;
        not_built_yet()
    }

    /// `Effect::ReloadFromOrigin`: `reloadFromOrigin`, a load like `Reload`.
    pub(crate) fn reload_from_origin(&mut self, tab: TabId) -> Result<(), WebError> {
        let _ = tab;
        not_built_yet()
    }

    /// `Effect::PauseMedia`: `pauseAllMediaPlaybackWithCompletionHandler:`.
    pub(crate) fn pause_media(&mut self, tab: TabId) -> Result<(), WebError> {
        let _ = tab;
        not_built_yet()
    }
}
