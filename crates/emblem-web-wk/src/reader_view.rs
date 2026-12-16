//! The reading view (F9, inv #13): `Effect::CreateReaderView` makes a `WKWebView` that shows the
//! page `emblem_domain::reader::render` wrote, locked down so that nothing the article's page
//! said can run, load or navigate.
//!
//! - **JavaScript off** for the page (`config::reader_configuration`: `WKWebpagePreferences.
//!   allowsContentJavaScript = false`), on top of the page's own `Content-Security-Policy`. The
//!   app's scripts in the isolated world still run (`eval`, find): that is not the page's.
//! - **A data store of its own that keeps nothing** (`WKWebsiteDataStore.nonPersistentDataStore`):
//!   never the world's, and never a private tab's store either, whoever the source was. It lives
//!   and dies with the view, so a reading view's image requests carry no cookie and leave no cache.
//! - **The content rules applied** (Shield): the view's controller joins the rule lists like any
//!   view's (`rules`), so a tracker image in the article is blocked.
//! - **One load.** `loadHTMLString(html, baseURL: source)` is the first navigation; every other
//!   navigation action, in any frame, is cancelled (`Gate`), a response is allowed only for the
//!   main frame, and a download, a pop-up and a sign-in never happen (`delegates`).
//! - **Silent about its page.** `loadHTMLString` with a `source` base makes WebKit report the
//!   *source's* address as the page's. The view sends no `Committed`, no `Title`, collects no icon:
//!   the tab is at `emblem://reader?tab=N`, titled with the article, and is no history visit
//!   (`delegates`). It does send `LoadFinished` and `ContentCrashed`.
//! - **No nap.** A reading view that sleeps is forgotten, not snapshotted with its interaction
//!   state: restoring that state would load the source's address from the network. The engine
//!   keeps the page it generated and wakes the tab with `CreateReaderView` again.
//! - No gesture ledger and no find style (the view has no page script to feed one; find's colours
//!   are a user style sheet and are added as for any view).

#![allow(unsafe_code)]

use emblem_engine::WebError;
use emblem_primitives::{SiteUrl, SurfaceId, TabId};

use crate::view::{Links, View};
use crate::{WkEngine, config, find, spi};

/// What a reading view lets through: its first main-frame load (the generated page), and nothing
/// else, in any frame, ever. Pure, so the rule is unit tested without a view.
#[derive(Debug)]
pub(crate) struct Gate {
    first: bool,
}

impl Gate {
    /// A view that has not loaded its page yet.
    pub(crate) fn expecting_first() -> Gate {
        Gate { first: true }
    }

    /// Decides one navigation action: `true` lets it through. Only the main frame's first.
    pub(crate) fn allows(&mut self, main_frame: bool) -> bool {
        if main_frame && self.first {
            self.first = false;
            true
        } else {
            false
        }
    }

    /// The first page has committed: no navigation is the first any more, whether or not WebKit
    /// asked about the load that made it (it may not, for a string).
    pub(crate) fn spent(&mut self) {
        self.first = false;
    }
}

/// Makes the reading view of `tab` and starts its load. A view already there for `tab` is
/// destroyed first. Answers the new view's surface.
pub(crate) fn create(
    engine: &mut WkEngine,
    tab: TabId,
    source: &SiteUrl,
    html: &str,
) -> Result<SurfaceId, WebError> {
    engine.forget(tab);
    let surface = engine.popups.new_surface();
    // A store of its own, never the world's: a source in a private tab does not lend its either.
    let store = config::private_store(engine.mtm);
    let config = config::reader_configuration(engine.mtm, &engine.app_name, &store);
    // SAFETY: a property read of a live configuration on the main thread.
    let controller = unsafe { config.userContentController() };
    if engine.style_sheet_spi {
        spi::add_user_style_sheet(&controller, find::HIGHLIGHT_CSS);
    }
    let view = View::new(
        engine.mtm,
        Some(tab),
        surface,
        &config,
        Some(store),
        true,
        Links {
            events: std::rc::Rc::clone(&engine.events),
            popups: engine.popups.weak(),
            desk: std::rc::Rc::downgrade(&engine.desk),
            downloads: std::rc::Rc::downgrade(&engine.downloads),
            curtain: std::rc::Rc::downgrade(&engine.curtain),
            agent_diag: false,
        },
    );
    if let Ok(mut rules) = engine.rules.try_borrow_mut() {
        rules.add_view(tab, view.controller());
    }
    // Registered before the load, so what the load reports finds its view.
    let view = engine.views.entry(tab).or_insert(view);
    if let Err(refused) = view.load_html(html, source) {
        // The engine records no view for a refused effect, so none is left here either.
        engine.forget(tab);
        return Err(refused);
    }
    Ok(surface)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_reading_view_lets_in_its_first_main_frame_load_and_nothing_else() {
        let mut gate = Gate::expecting_first();
        // A frame's navigation never is the first, even before the page's own.
        assert!(!gate.allows(false));
        assert!(gate.allows(true), "the generated page");
        for _ in 0..3 {
            assert!(!gate.allows(true), "a second main-frame navigation");
            assert!(!gate.allows(false), "a frame");
        }
    }

    #[test]
    fn a_committed_page_closes_the_gate_even_if_it_never_asked() {
        let mut gate = Gate::expecting_first();
        gate.spent();
        assert!(!gate.allows(true));
        assert!(!gate.allows(false));
    }
}
