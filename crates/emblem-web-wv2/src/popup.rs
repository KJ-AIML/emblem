//! Pending views for page-opened windows (`NewWindowRequested`, `AdoptView`, `RejectView`,
//! `WindowCloseRequested`; P7 W2-B, mirrors `emblem-web-wk::popup`).
//!
//! When a page opens a window (`target="_blank"` or `window.open`) with a trusted gesture or from
//! an allowed site (`Settings::popup_sites`), and the opener has room:
//! - `NewWindowRequested` marks `Handled = true`, takes an `ICoreWebView2Deferral`, creates a
//!   pending [`View`] (sharing the opener's `private` flag and `StoreKey`) under a fresh
//!   `SurfaceId`, stores it here, and emits `WebEvent::Opened { opener, surface: Some(surface), .. }`.
//! - When the pending view's controller finishes initializing, it calls `SetNewWindow(&webview)`
//!   and completes the deferral so `window.open` gets a live `WindowProxy`.
//! - While pending, the view's `WebEvent`s are held inside the view (`HELD_CAP`) and replayed
//!   under the adopting tab when `Effect::AdoptView { tab, surface }` runs.
//! - `Effect::RejectView { surface }`, opener close/crash (`drop_of`), or expiry past
//!   [`PENDING_TTL`] (pruned on `apply()`, zero timers) hands the pending view back as [`Gone`]
//!   with its opener: the engine moves its downloads to the opener and keeps the view hidden
//!   while it owns one (#115, #84), else destroys it (its `PopupHandoff` completes any pending
//!   deferral with `Handled = true` and no `NewWindow`).
//! - If the page calls `window.close()` while still pending, `close_by_page` moves the view to
//!   the graveyard (handed back by the next `prune()`, never inside WebView2's own callback) and
//!   records its surface in `closed` so `AdoptView` returns `WebError::closed_by_page`.

#![allow(unsafe_code)]

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::time::{Duration, Instant};

use emblem_primitives::{SurfaceId, TabId};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2Deferral, ICoreWebView2NewWindowRequestedEventArgs,
};
use windows::Win32::Foundation::HWND;

use crate::view::View;
use crate::wv;

/// Maximum time a pending view waits for `AdoptView` / `RejectView` before `prune` destroys it.
pub const PENDING_TTL: Duration = Duration::from_secs(30);

/// Maximum pending views per opener tab.
pub const MAX_PENDING_PER_OPENER: usize = 4;

/// Maximum total pending views across the engine.
pub const MAX_PENDING: usize = 16;

/// Maximum remembered surfaces closed by their own page while pending.
const MAX_CLOSED: usize = 64;

/// Holds WebView2's `NewWindowRequested` args + deferral until the pending view's controller is
/// ready (or completes the deferral cleanly on drop if rejected/destroyed before ready).
pub(crate) struct PopupHandoff {
    inner: Option<(
        ICoreWebView2NewWindowRequestedEventArgs,
        ICoreWebView2Deferral,
    )>,
}

impl PopupHandoff {
    pub(crate) fn new(
        args: ICoreWebView2NewWindowRequestedEventArgs,
        deferral: ICoreWebView2Deferral,
    ) -> Self {
        Self {
            inner: Some((args, deferral)),
        }
    }

    /// Attaches `webview` to the `NewWindowRequested` args and completes the deferral.
    pub(crate) fn complete_with_webview(mut self, webview: &ICoreWebView2) {
        if let Some((args, deferral)) = self.inner.take() {
            // SAFETY: attaches the newly created live `ICoreWebView2` to the deferred event.
            let _set = unsafe { args.SetNewWindow(webview) };
            // SAFETY: completes the deferral once.
            let _done = unsafe { deferral.Complete() };
        }
    }
}

impl Drop for PopupHandoff {
    fn drop(&mut self) {
        wv::guard(|| {
            if let Some((_args, deferral)) = self.inner.take() {
                // `SetHandled(true)` was already set before deferral; completing without
                // `SetNewWindow` cleanly cancels the popup without leaking the deferral.
                // SAFETY: completes the held deferral once on teardown.
                let _done = unsafe { deferral.Complete() };
            }
        });
    }
}

struct Pending {
    view: View,
    opener: TabId,
    made: Instant,
}

/// A pending view that will never be adopted, handed back to the engine with the tab that
/// opened it (its downloads move there: `Downloads::orphaned`).
pub(crate) struct Gone {
    pub(crate) surface: SurfaceId,
    pub(crate) opener: TabId,
    pub(crate) view: View,
}

/// Manages surface IDs, pending popup views, closed-by-page markers, graveyard, and allowed popup
/// sites (`Settings::popup_sites`) for one `WvEngine`.
pub(crate) struct Popups {
    last_surface: Cell<u64>,
    pending: RefCell<BTreeMap<SurfaceId, Pending>>,
    closed: RefCell<Vec<SurfaceId>>,
    graveyard: RefCell<Vec<Gone>>,
    allowed: RefCell<BTreeSet<String>>,
}

impl Popups {
    pub(crate) fn new() -> Self {
        Self {
            last_surface: Cell::new(0),
            pending: RefCell::new(BTreeMap::new()),
            closed: RefCell::new(Vec::new()),
            graveyard: RefCell::new(Vec::new()),
            allowed: RefCell::new(BTreeSet::new()),
        }
    }

    /// Allocates a fresh engine-unique `SurfaceId`.
    pub(crate) fn new_surface(&self) -> SurfaceId {
        let next = self.last_surface.get().saturating_add(1);
        self.last_surface.set(next);
        SurfaceId(next)
    }

    /// Replaces the allowed popup sites (`Settings::popup_sites`). Returns `true` if changed.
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

    /// Returns `true` if `site` (registrable domain) is allowed to open pop-ups without a gesture.
    pub(crate) fn site_allowed(&self, site: &str) -> bool {
        self.allowed.try_borrow().is_ok_and(|a| a.contains(site))
    }

    /// Returns `true` if `opener` may create one more pending view under the caps.
    pub(crate) fn has_room(&self, opener: TabId) -> bool {
        self.pending.try_borrow().is_ok_and(|p| {
            p.len() < MAX_PENDING
                && p.values().filter(|v| v.opener == opener).count() < MAX_PENDING_PER_OPENER
        })
    }

    /// Registers a newly created pending view under `surface`.
    pub(crate) fn insert_pending(&self, surface: SurfaceId, opener: TabId, view: View) -> bool {
        let Ok(mut pending) = self.pending.try_borrow_mut() else {
            view.destroy();
            return false;
        };
        pending.insert(
            surface,
            Pending {
                view,
                opener,
                made: Instant::now(),
            },
        );
        true
    }

    /// Looks up the container `HWND` of a pending view (if `native_view` is queried before adopt).
    pub(crate) fn native_view(&self, surface: SurfaceId) -> Option<HWND> {
        self.pending
            .try_borrow()
            .ok()?
            .get(&surface)
            .map(|p| p.view.hwnd())
    }

    /// Moves pending `surface` to the graveyard and records it as closed by its own page.
    pub(crate) fn close_by_page(&self, surface: SurfaceId) -> bool {
        let gone = self
            .pending
            .try_borrow_mut()
            .ok()
            .and_then(|mut p| p.remove(&surface));
        let Some(gone) = gone else {
            return false;
        };
        if let Ok(mut graveyard) = self.graveyard.try_borrow_mut() {
            graveyard.push(Gone {
                surface,
                opener: gone.opener,
                view: gone.view,
            });
        }
        if let Ok(mut closed) = self.closed.try_borrow_mut() {
            closed.push(surface);
            if closed.len() > MAX_CLOSED {
                closed.remove(0);
            }
        }
        true
    }

    /// Returns `true` if `surface` was closed by its page while pending, consuming that marker.
    pub(crate) fn take_closed(&self, surface: SurfaceId) -> bool {
        let Ok(mut closed) = self.closed.try_borrow_mut() else {
            return false;
        };
        let was = closed.contains(&surface);
        closed.retain(|s| *s != surface);
        was
    }

    /// Takes a pending view out for `AdoptView` or `RejectView`.
    pub(crate) fn take(&self, surface: SurfaceId) -> Option<Gone> {
        let mut pending = self.pending.try_borrow_mut().ok()?;
        pending.remove(&surface).map(|p| Gone {
            surface,
            opener: p.opener,
            view: p.view,
        })
    }

    /// Hands back every pending view opened by `opener` (when `opener` closes or crashes).
    pub(crate) fn drop_of(&self, opener: TabId) -> Vec<Gone> {
        self.drop_where(|p| p.opener == opener)
    }

    /// Moves every pending view opened by `opener` to the graveyard (its renderer crashed, inside
    /// a WebView2 callback): the next `prune` hands them back to the engine.
    pub(crate) fn bury_of(&self, opener: TabId) {
        let gone = self.drop_where(|p| p.opener == opener);
        if let Ok(mut graveyard) = self.graveyard.try_borrow_mut() {
            graveyard.extend(gone);
        } else {
            for g in gone {
                g.view.destroy();
            }
        }
    }

    /// Hands back pending views older than [`PENDING_TTL`] and those their page closed (the
    /// graveyard).
    pub(crate) fn prune(&self, now: Instant) -> Vec<Gone> {
        let mut gone = self.drop_where(|p| now.saturating_duration_since(p.made) > PENDING_TTL);
        if let Ok(mut g) = self.graveyard.try_borrow_mut() {
            gone.append(&mut g);
        }
        gone
    }

    /// Destroys every remaining pending and graveyards view (engine teardown).
    pub(crate) fn clear_all(&self) {
        let pending = self
            .pending
            .try_borrow_mut()
            .map(|mut p| std::mem::take(&mut *p))
            .unwrap_or_default();
        for (_, p) in pending {
            p.view.destroy();
        }
        let buried = self
            .graveyard
            .try_borrow_mut()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default();
        for gone in buried {
            gone.view.destroy();
        }
    }

    fn drop_where(&self, doomed: impl Fn(&Pending) -> bool) -> Vec<Gone> {
        let gone: Vec<(SurfaceId, Pending)> = match self.pending.try_borrow_mut() {
            Ok(mut pending) => {
                let keys: Vec<SurfaceId> = pending
                    .iter()
                    .filter(|(_, p)| doomed(p))
                    .map(|(s, _)| *s)
                    .collect();
                keys.into_iter()
                    .filter_map(|s| pending.remove(&s).map(|p| (s, p)))
                    .collect()
            }
            Err(_) => Vec::new(),
        };
        gone.into_iter()
            .map(|(surface, p)| Gone {
                surface,
                opener: p.opener,
                view: p.view,
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn popups_allocates_monotonic_surfaces_and_tracks_allowed_sites() {
        let popups = Popups::new();
        assert_eq!(popups.new_surface(), SurfaceId(1));
        assert_eq!(popups.new_surface(), SurfaceId(2));
        assert!(popups.has_room(TabId(1)));

        let mut sites = BTreeSet::new();
        sites.insert("example.com".to_owned());
        assert!(popups.set_allowed(&sites));
        assert!(!popups.set_allowed(&sites));
        assert!(popups.site_allowed("example.com"));
        assert!(!popups.site_allowed("other.example"));
    }

    #[test]
    fn closed_surface_marker_is_consumed_once_and_capped() {
        let popups = Popups::new();
        if let Ok(mut closed) = popups.closed.try_borrow_mut() {
            for i in 1..=u64::try_from(MAX_CLOSED + 5).unwrap_or(69) {
                closed.push(SurfaceId(i));
                if closed.len() > MAX_CLOSED {
                    closed.remove(0);
                }
            }
        }
        assert!(!popups.take_closed(SurfaceId(1)), "oldest evicted past cap");
        let last = SurfaceId(u64::try_from(MAX_CLOSED + 5).unwrap_or(69));
        assert!(popups.take_closed(last));
        assert!(!popups.take_closed(last), "consumed on first take_closed");
    }
}
