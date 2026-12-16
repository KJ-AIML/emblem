//! Pending views: the views WebKit makes us create for a page that opens a window (inv #9,
//! plan decision 2).
//!
//! `webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:` must return the
//! new `WKWebView` at once, made with the configuration WebKit hands over (the opener's: its
//! data store, so a private opener's pop-up is private too, and its user content controller,
//! so the gesture ledger and the Shield rules are already there). So the delegate makes it
//! there (`Popups::open_pending`), gives it a fresh `SurfaceId` and keeps it here, *pending*: it
//! is no tab's, the app never places it, and what its delegate reports is held until a tab owns
//! it. Then it sends `WebEvent::Opened`, and the engine answers:
//! - `Effect::AdoptView {tab, surface}`: the view becomes `tab`'s (`WkEngine::adopt`) and the
//!   held events go out under `tab`;
//! - `Effect::RejectView {surface}`: the view is destroyed (`Popups::take`, then dropped).
//!
//! **Bounded.** A page gets a pending view only for a window opened with a gesture
//! (`Delegate::open_window`, which spends the gesture) or from a site the person allowed
//! (`Settings::popup_sites`, `set_allowed`: so its `window.open` returns a live window), and at most `MAX_PENDING_PER_OPENER` per
//! opener and `MAX_PENDING` in all (`has_room`). Any other window gets no view at all (WebKit
//! gets nil, so nothing loads and no tracker in it runs): it is `Opened {surface: None}`, and the
//! engine lists it as blocked, or makes its tab's view itself.
//!
//! **Closed by its page.** A pending view whose page calls `window.close()` before the engine
//! answered (`webViewDidClose:`) is dropped (`close_by_page`), and its surface is remembered
//! (`closed`, at most `MAX_CLOSED`): an `AdoptView` of it is then refused with
//! `WebError::closed_by_page`, so the engine closes the tab instead of giving it a fresh view.
//! The view itself goes to the graveyard and is released at the next `WebEngine::apply`
//! (`prune`): not inside WebKit's own callback about it.
//!
//! A pending view never leaks:
//! - when its opener's view goes (`DestroyView`, the tab closed or slept... a sleep keeps them:
//!   only a close, `forget`) or its content process dies, its pending views are destroyed here
//!   (`Popups::drop_of`), and a later `RejectView` of them is a no-op;
//! - a pending view older than `PENDING_TTL` is destroyed at the next `WebEngine::apply`
//!   (`Popups::prune`): a backstop for an `Opened` that never got an answer. Nothing runs on a
//!   timer, so an idle browser does no work.
//!
//! A pending view cannot open a window itself (`Delegate` returns nil: it has no tab to be the
//! opener).

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use emblem_primitives::{SurfaceId, TabId};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};

use crate::dialog::Desk;
use crate::view::{Links, View};

/// How long a pending view may wait for the engine's answer before it is destroyed anyway.
pub const PENDING_TTL: Duration = Duration::from_secs(30);

/// At most this many pending views per opener; past it a window gets no view
/// (`Opened {surface: None}`), and the engine makes the tab's view itself if it opens one.
pub const MAX_PENDING_PER_OPENER: usize = 4;

/// At most this many pending views in all.
pub const MAX_PENDING: usize = 16;

/// At most this many surfaces closed by their page are remembered (the oldest forgotten).
const MAX_CLOSED: usize = 64;

struct Pending {
    view: View,
    opener: TabId,
    made: Instant,
}

/// The surfaces and the pending views of one engine, shared with every view's delegate (which
/// holds it weakly, so the engine owns it).
pub(crate) struct Popups {
    mtm: MainThreadMarker,
    events: crate::Events,
    /// Where every view's dialog handlers wait (`dialog`).
    desk: Weak<Desk>,
    downloads: Weak<crate::download::Downloads>,
    /// What to hide: a pending view gets the person's sheet of its page's host (`curtain`).
    curtain: Weak<crate::curtain::Curtain>,
    last_surface: Cell<u64>,
    pending: RefCell<BTreeMap<SurfaceId, Pending>>,
    /// Pending surfaces whose page closed them, oldest first (see the module docs).
    closed: RefCell<Vec<SurfaceId>>,
    /// Views closed by their page, released at the next `prune`.
    graveyard: RefCell<Vec<View>>,
    /// The sites (registrable domains) whose pages may open windows without a gesture
    /// (`Settings::popup_sites`, as the app last told us: `WkEngine::set_popup_sites`).
    allowed: RefCell<BTreeSet<String>>,
    me: Weak<Popups>,
}

impl Popups {
    pub(crate) fn new(
        mtm: MainThreadMarker,
        events: crate::Events,
        desk: Weak<Desk>,
        downloads: Weak<crate::download::Downloads>,
        curtain: Weak<crate::curtain::Curtain>,
    ) -> Rc<Popups> {
        Rc::new_cyclic(|me| Popups {
            mtm,
            events,
            desk,
            downloads,
            curtain,
            last_surface: Cell::new(0),
            pending: RefCell::new(BTreeMap::new()),
            closed: RefCell::new(Vec::new()),
            graveyard: RefCell::new(Vec::new()),
            allowed: RefCell::new(BTreeSet::new()),
            me: me.clone(),
        })
    }

    /// A surface id no view of this engine has had.
    pub(crate) fn new_surface(&self) -> SurfaceId {
        let next = self.last_surface.get().saturating_add(1);
        self.last_surface.set(next);
        SurfaceId(next)
    }

    /// A weak handle for a view's delegate.
    pub(crate) fn weak(&self) -> Weak<Popups> {
        self.me.clone()
    }

    /// The sites whose pages may open windows without a gesture are `sites` from now on. `true`
    /// when that changed.
    pub(crate) fn set_allowed(&self, sites: &BTreeSet<String>) -> bool {
        let Ok(mut allowed) = self.allowed.try_borrow_mut() else {
            return false;
        };
        if *allowed == *sites {
            return false;
        }
        allowed.clone_from(sites);
        true
    }

    /// May a page on `site` (a registrable domain, `popups::site_of`) open windows without a
    /// gesture?
    pub(crate) fn site_allowed(&self, site: &str) -> bool {
        self.allowed.try_borrow().is_ok_and(|a| a.contains(site))
    }

    /// Makes the view for a window `opener`'s page opened, with WebKit's `config`, and keeps it
    /// pending. Answers its surface and the view WebKit must get back. `gesture`: the person
    /// clicked or pressed a key for it; without one (a site on the allow list) the window's first
    /// navigation is not the person's (`Delegate::forget_opener_gesture`).
    pub(crate) fn open_pending(
        &self,
        config: &WKWebViewConfiguration,
        opener: TabId,
        gesture: bool,
    ) -> Option<(SurfaceId, Retained<WKWebView>)> {
        // SAFETY: property reads of a live configuration on the main thread.
        let store = unsafe { config.websiteDataStore() };
        // SAFETY: a property read of a live store on the main thread.
        let private_store = (!unsafe { store.isPersistent() }).then_some(store);
        let surface = self.new_surface();
        let view = View::new(
            self.mtm,
            None,
            surface,
            config,
            private_store,
            false,
            Links {
                events: Rc::clone(&self.events),
                popups: self.weak(),
                desk: self.desk.clone(),
                downloads: self.downloads.clone(),
                curtain: self.curtain.clone(),
                agent_diag: false,
            },
        );
        if !gesture {
            view.delegate.forget_opener_gesture();
        }
        let web = view.web.clone();
        let mut pending = self.pending.try_borrow_mut().ok()?;
        pending.insert(
            surface,
            Pending {
                view,
                opener,
                made: Instant::now(),
            },
        );
        Some((surface, web))
    }

    /// May `opener` have one more pending view (`MAX_PENDING_PER_OPENER`, `MAX_PENDING`)?
    pub(crate) fn has_room(&self, opener: TabId) -> bool {
        self.pending.try_borrow().is_ok_and(|p| {
            p.len() < MAX_PENDING
                && p.values().filter(|v| v.opener == opener).count() < MAX_PENDING_PER_OPENER
        })
    }

    /// The page of the pending view showing `web` closed it: it leaves the pending views for the
    /// graveyard, and its surface is remembered as closed by its page. `false` when `web` is no
    /// pending view.
    pub(crate) fn close_by_page(&self, web: &WKWebView) -> bool {
        let Ok(mut pending) = self.pending.try_borrow_mut() else {
            return false;
        };
        let Some(surface) = pending
            .iter()
            .find(|(_, p)| std::ptr::eq(&*p.view.web, web))
            .map(|(s, _)| *s)
        else {
            return false;
        };
        let Some(gone) = pending.remove(&surface) else {
            return false;
        };
        drop(pending);
        gone.view.stop();
        if let Ok(mut graveyard) = self.graveyard.try_borrow_mut() {
            graveyard.push(gone.view);
        }
        if let Ok(mut closed) = self.closed.try_borrow_mut() {
            closed.push(surface);
            if closed.len() > MAX_CLOSED {
                closed.remove(0);
            }
        }
        true
    }

    /// Was `surface` a pending view its page closed? It is forgotten either way (the engine's
    /// answer about it has come).
    pub(crate) fn take_closed(&self, surface: SurfaceId) -> bool {
        let Ok(mut closed) = self.closed.try_borrow_mut() else {
            return false;
        };
        let was = closed.contains(&surface);
        closed.retain(|s| *s != surface);
        was
    }

    /// Takes the pending view `surface` out (to adopt or to drop it), with its opener.
    pub(crate) fn take(&self, surface: SurfaceId) -> Option<View> {
        let mut pending = self.pending.try_borrow_mut().ok()?;
        pending.remove(&surface).map(|p| p.view)
    }

    /// Destroys every pending view `opener` opened (it closed, or its page crashed).
    pub(crate) fn drop_of(&self, opener: TabId) {
        self.drop_where(|p| p.opener == opener);
    }

    /// Destroys every pending view older than `PENDING_TTL` at `now`, and releases the views
    /// their page closed.
    pub(crate) fn prune(&self, now: Instant) {
        self.drop_where(|p| now.saturating_duration_since(p.made) > PENDING_TTL);
        let buried = self
            .graveyard
            .try_borrow_mut()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        drop(buried);
    }

    /// The pending surfaces, in order.
    pub(crate) fn surfaces(&self) -> Vec<SurfaceId> {
        self.pending
            .try_borrow()
            .map(|p| p.keys().copied().collect())
            .unwrap_or_default()
    }

    fn drop_where(&self, doomed: impl Fn(&Pending) -> bool) {
        // Taken out under the borrow, dropped after it: a view's drop calls into WebKit.
        let gone: Vec<(SurfaceId, Pending)> = match self.pending.try_borrow_mut() {
            Ok(mut pending) => {
                let keys: Vec<SurfaceId> = pending
                    .iter()
                    .filter(|(_, p)| doomed(p))
                    .map(|(s, _)| *s)
                    .collect();
                keys.iter()
                    .filter_map(|s| pending.remove(s).map(|p| (*s, p)))
                    .collect()
            }
            Err(_) => Vec::new(),
        };
        for (surface, p) in gone {
            // Its downloads stop with it (as for a `RejectView`): nobody will ever adopt them.
            if let Some(downloads) = self.downloads.upgrade() {
                downloads.view_rejected(surface);
            }
            p.view.stop();
            drop(p);
        }
    }
}
