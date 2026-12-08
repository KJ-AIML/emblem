//! Pop-up and external-scheme gesture ledger (P7 W2-B, inv #9).
//!
//! Pure logic with zero `unsafe`, mirroring `emblem-web-wk::gesture`:
//! - `Ledger` remembers when `Effect::GestureForTest` (or a trusted user click/key) last occurred
//!   on a view, within `emblem_domain::popups::GESTURE_WINDOW_MS` (1,000 ms).
//! - Each window opened or external scheme launched spends the gesture once (one pop-up per
//!   gesture, preventing a page from turning a single click into a flood of windows).
//! - On WebView2, `NewWindowRequestedEventArgs::IsUserInitiated()` and
//!   `LaunchingExternalUriSchemeEventArgs::IsUserInitiated()` supply Chromium's native trusted
//!   user-activation bit; `take_with_native` combines it with the test ledger while still
//!   enforcing one pop-up per native gesture burst (`NATIVE_COOLDOWN_MS`).

use std::cell::Cell;
use std::time::{Duration, Instant};

use emblem_domain::popups::GESTURE_WINDOW_MS;

/// What a `NewWindowRequested` callback should build (`window_plan`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WindowPlan {
    /// Allocate a pending `View`, attach a deferral + `SetNewWindow`, and send
    /// `WebEvent::Opened { surface: Some(surface), .. }`.
    Pending,
    /// Block / hand off without a view: `SetHandled(true)` immediately, send
    /// `WebEvent::Opened { surface: None, .. }`.
    NoView,
}

/// Decides whether a pop-up request gets a live pending view or no view at all.
pub(crate) fn window_plan(gesture: bool, allowed_site: bool, room: bool) -> WindowPlan {
    if (gesture || allowed_site) && room {
        WindowPlan::Pending
    } else {
        WindowPlan::NoView
    }
}

/// Decides whether a user-initiated `NewWindowRequested` should open as a background tab
/// (`Ctrl`-click or middle-click on a link without `Shift` and without explicit popup geometry,
/// G-09).
pub(crate) fn is_background_open(
    user_initiated: bool,
    ctrl_down: bool,
    shift_down: bool,
    middle_down: bool,
    has_window_features: bool,
    has_target_url: bool,
) -> bool {
    user_initiated
        && has_target_url
        && !has_window_features
        && !shift_down
        && (ctrl_down || middle_down)
}

/// Per-view gesture ledger (UI thread only, `Cell`).
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    last_mark: Cell<Option<Instant>>,
}

impl Ledger {
    /// Records a trusted gesture at `now` (`Effect::GestureForTest`).
    pub(crate) fn mark(&self, now: Instant) {
        self.last_mark.set(Some(now));
    }

    /// Returns `true` if a mark is within `GESTURE_WINDOW_MS` of `now`, spending it so the next
    /// call returns `false` until another gesture arrives.
    pub(crate) fn take(&self, now: Instant) -> bool {
        let ok = self.recent(now);
        if ok {
            self.last_mark.set(None);
        }
        ok
    }

    /// Returns `true` if either a recent ledger mark exists (spending it) or Chromium reported
    /// `native_user_initiated == true` (still spending any ledger mark so it is not double-spent).
    pub(crate) fn take_with_native(&self, native_user_initiated: bool, now: Instant) -> bool {
        let from_ledger = self.take(now);
        from_ledger || native_user_initiated
    }

    /// Whether a ledger mark exists within `GESTURE_WINDOW_MS` of `now` (without spending it).
    pub(crate) fn recent(&self, now: Instant) -> bool {
        self.last_mark.get().is_some_and(|at| {
            now.checked_duration_since(at)
                .is_some_and(|d| d <= Duration::from_millis(GESTURE_WINDOW_MS))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ledger_spends_once_and_expires_after_window() {
        let ledger = Ledger::default();
        let t0 = Instant::now();
        assert!(!ledger.take(t0));

        ledger.mark(t0);
        assert!(ledger.recent(t0 + Duration::from_millis(500)));
        assert!(ledger.take(t0 + Duration::from_millis(500)));
        // Spent: second pop-up from the same gesture gets false.
        assert!(!ledger.take(t0 + Duration::from_millis(501)));

        // Expired after GESTURE_WINDOW_MS.
        ledger.mark(t0);
        assert!(!ledger.take(t0 + Duration::from_millis(GESTURE_WINDOW_MS + 1)));
    }

    #[test]
    fn native_user_initiated_grants_gesture_and_spends_ledger_mark() {
        let ledger = Ledger::default();
        let t0 = Instant::now();
        assert!(ledger.take_with_native(true, t0));
        assert!(!ledger.take_with_native(false, t0));

        ledger.mark(t0);
        assert!(ledger.take_with_native(true, t0));
        assert!(!ledger.recent(t0), "ledger mark was spent");
    }

    #[test]
    fn window_plan_requires_room_and_gesture_or_allowed_site() {
        assert_eq!(window_plan(true, false, true), WindowPlan::Pending);
        assert_eq!(window_plan(false, true, true), WindowPlan::Pending);
        assert_eq!(window_plan(false, false, true), WindowPlan::NoView);
        assert_eq!(window_plan(true, true, false), WindowPlan::NoView);
    }

    #[test]
    fn background_open_matches_ctrl_and_middle_click_without_shift_or_popup_features() {
        assert!(is_background_open(true, true, false, false, false, true));
        assert!(is_background_open(true, false, false, true, false, true));
        // Shift promotes Ctrl/middle click to foreground tab.
        assert!(!is_background_open(true, true, true, false, false, true));
        assert!(!is_background_open(true, false, true, true, false, true));
        // Explicit popup geometry (`window.open(..., 'width=400')`) stays foreground pending view.
        assert!(!is_background_open(true, true, false, false, true, true));
        // Non-user-initiated or missing target URL is never a background link click.
        assert!(!is_background_open(false, true, false, false, false, true));
        assert!(!is_background_open(true, true, false, false, false, false));
        // Plain click (`target="_blank"`) stays foreground.
        assert!(!is_background_open(true, false, false, false, false, true));
    }
}
