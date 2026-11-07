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
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use emblem_primitives::{SurfaceId, TabId};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};

use crate::view::View;

/// How long a pending view may wait for the engine's answer before it is destroyed anyway.
pub const PENDING_TTL: Duration = Duration::from_secs(30);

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
    last_surface: Cell<u64>,
    pending: RefCell<BTreeMap<SurfaceId, Pending>>,
    me: Weak<Popups>,
}

impl Popups {
    pub(crate) fn new(mtm: MainThreadMarker, events: crate::Events) -> Rc<Popups> {
        Rc::new_cyclic(|me| Popups {
            mtm,
            events,
            last_surface: Cell::new(0),
            pending: RefCell::new(BTreeMap::new()),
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

    /// Makes the view for a window `opener`'s page opened, with WebKit's `config`, and keeps it
    /// pending. Answers its surface and the view WebKit must get back.
    pub(crate) fn open_pending(
        &self,
        config: &WKWebViewConfiguration,
        opener: TabId,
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
            Rc::clone(&self.events),
            self.weak(),
        );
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

    /// Takes the pending view `surface` out (to adopt or to drop it), with its opener.
    pub(crate) fn take(&self, surface: SurfaceId) -> Option<View> {
        let mut pending = self.pending.try_borrow_mut().ok()?;
        pending.remove(&surface).map(|p| p.view)
    }

    /// Destroys every pending view `opener` opened (it closed, or its page crashed).
    pub(crate) fn drop_of(&self, opener: TabId) {
        self.drop_where(|p| p.opener == opener);
    }

    /// Destroys every pending view older than `PENDING_TTL` at `now`.
    pub(crate) fn prune(&self, now: Instant) {
        self.drop_where(|p| now.saturating_duration_since(p.made) > PENDING_TTL);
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
        let gone: Vec<Pending> = match self.pending.try_borrow_mut() {
            Ok(mut pending) => {
                let keys: Vec<SurfaceId> = pending
                    .iter()
                    .filter(|(_, p)| doomed(p))
                    .map(|(s, _)| *s)
                    .collect();
                keys.iter().filter_map(|s| pending.remove(s)).collect()
            }
            Err(_) => Vec::new(),
        };
        for p in gone {
            p.view.stop();
            drop(p);
        }
    }
}
