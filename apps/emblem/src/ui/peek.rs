//! The peek: a folded sidebar comes out when the pointer rests at the window's left edge, and goes
//! when the pointer has been away from it for a moment (P3c Task 4).
//!
//! This is only the state machine. It knows no window and no clock: the caller reports where the
//! pointer is (`on_pointer`) and acts on what it says.
//!
//! - **Show.** The pointer has stayed at the left edge, within `PEEK_EDGE` points of it, for
//!   `PEEK_DWELL_MS`. Passing through the edge does not count, and neither does arriving at it
//!   from outside the window (a pointer crossing from another display, or from the desktop): that
//!   pointer must first move into the window and come back, so it is a person who means it.
//! - **Overshoot.** A hand flung at the edge of a window that is not at the screen's own edge
//!   sails past it, so a pointer just outside the edge (less than `PEEK_OVERSHOOT` points,
//!   `x < 0`), when it got there from the window, is at the edge while the sidebar is hidden and
//!   over the sidebar while it is out. One that came from beyond, or went on through, is neither.
//!   A timer repeat of a position outside the window comes with `from_inside = false`: the machine
//!   remembers that this pointer left the window by its edge.
//! - **Hide.** The pointer has been off the sidebar (further right than its width, or outside the
//!   window and its overshoot) for `PEEK_GRACE_MS`. Coming back within that time keeps it, and a
//!   new departure starts a new count.
//! - **Field focus** keeps it open: while the address field has the keyboard the machine never says
//!   `Hide`. When the field lets go, the grace starts from the next report, not from a time the
//!   pointer left long before.
//! - **Someone else** opening or closing the sidebar (⌘S, ⌘L, an overlay that failed to open, full
//!   screen) tells the machine with `set_shown`, or it would believe what it last said.
//!
//! **Timer.** A resting pointer sends no moves, so the dwell and the grace end only when the caller
//! reports again. `pending()` says when one is owed: while it is true, report the pointer's last
//! position every 50 ms or so (a timer, started on the first `true` and stopped on the first
//! `false`); while it is false, nothing is due and nothing should run (R1: an idle window costs no
//! timer). Ask after every `on_pointer`, `set_shown` and `set_field_focused`.
//!
//! **Full screen.** In full screen macOS brings the window's buttons down with the menu bar in the
//! top corner of the left edge, and a sidebar that came out there would cover them on the way to the
//! red one (Search's Fold.swift, #241). The machine has no `y`: while the sidebar is hidden, the
//! caller reports `inside_window = false` for the top 60 points of the left edge in full screen.

/// How close to the window's left edge, in points, the pointer counts as at the edge (Search's,
/// Fold.swift: 6).
pub const PEEK_EDGE: f32 = 6.;
/// How far past the left edge, in points, the pointer still counts as at the edge when it came
/// from the window (Search's, Fold.swift: 48).
pub const PEEK_OVERSHOOT: f32 = 48.;
/// How long the pointer must rest at the edge before the sidebar shows.
pub const PEEK_DWELL_MS: u64 = 150;
/// How long the pointer may be away from the sidebar before it hides.
pub const PEEK_GRACE_MS: u64 = 400;

/// What the caller does after a pointer report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PeekAction {
    None,
    Show,
    Hide,
}

/// The peek of one window.
#[derive(Debug, Clone)]
pub struct Peek {
    /// The sidebar's width: the pointer is over it up to this x.
    width: f32,
    shown: bool,
    field_focused: bool,
    /// The pointer has been inside the window beyond the edge since it came in: its next arrival
    /// at the edge is deliberate.
    armed: bool,
    /// The last report was inside the window, or just outside its left edge having left it there:
    /// a pointer outside that is still this one (`from_inside` says only where the report before
    /// was).
    crossing: bool,
    /// The last report was off the sidebar (and its overshoot).
    off_sidebar: bool,
    /// While hidden: when the pointer reached the edge (and has stayed there since).
    at_edge_since: Option<u64>,
    /// While shown: when the pointer left the sidebar (and has stayed off it since).
    away_since: Option<u64>,
}

/// How long `since` has been running at `now_ms`, starting it if it is not. A clock that went
/// back restarts it: a count never waits for a time that has not come yet.
fn elapsed(since: &mut Option<u64>, now_ms: u64) -> u64 {
    let start = since.get_or_insert(now_ms);
    if now_ms < *start {
        *start = now_ms;
    }
    now_ms.saturating_sub(*start)
}

impl Peek {
    /// A peek for a sidebar `width` points wide (a width that is not a number counts as none).
    pub fn new(width: f32) -> Peek {
        Peek {
            width: if width.is_finite() { width.max(0.) } else { 0. },
            shown: false,
            field_focused: false,
            armed: false,
            crossing: false,
            off_sidebar: false,
            at_edge_since: None,
            away_since: None,
        }
    }

    /// The sidebar is `width` points wide now (the person dragged its edge).
    pub fn set_width(&mut self, width: f32) {
        self.width = if width.is_finite() { width.max(0.) } else { 0. };
    }

    /// The sidebar is out (the last report said `Show` and none has said `Hide` since, or
    /// `set_shown` said so).
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// The sidebar was opened or closed by someone else (⌘S, ⌘L or ⌘T for the field, an overlay
    /// that failed to open, full screen): what the machine last said is no longer what is on
    /// screen. Whatever dwell or grace was running starts again with the next report.
    pub fn set_shown(&mut self, shown: bool) {
        self.shown = shown;
        self.at_edge_since = None;
        self.away_since = None;
    }

    /// A report is owed: a dwell or a grace is running, or would start at the next report (the
    /// sidebar is out, the pointer is off it and the field has let go). See the module doc for
    /// how to use it.
    pub fn pending(&self) -> bool {
        if self.shown {
            !self.field_focused && self.off_sidebar
        } else {
            self.at_edge_since.is_some()
        }
    }

    /// The address field has the keyboard, or has let go of it.
    pub fn set_field_focused(&mut self, focused: bool) {
        self.field_focused = focused;
        if focused {
            // Nothing was pending: whatever time the pointer had been away does not count.
            self.away_since = None;
        }
    }

    /// The pointer is at `x` points from the window's left edge (negative: outside it, to the
    /// left) at `now_ms`, a monotonic time in milliseconds. `inside_window` is where it is now;
    /// `from_inside` is whether its previous position was inside the window (false when it has
    /// just come in from outside). A position that is not a number is nowhere. See the module doc
    /// for the timer the caller owes (`pending`) and for full screen.
    pub fn on_pointer(
        &mut self,
        x: f32,
        inside_window: bool,
        from_inside: bool,
        now_ms: u64,
    ) -> PeekAction {
        // A position that is not a number is nowhere (R5: nothing here may panic or hang).
        let finite = x.is_finite();
        let inside = inside_window && finite;
        // Just outside the left edge, got to from the window (the report before was inside, or
        // was this same overshoot).
        let past = !inside_window
            && finite
            && x < 0.
            && x > -PEEK_OVERSHOOT
            && (from_inside || self.crossing);
        // A pointer that has just come in, or is outside, has not been seen inside yet: its
        // arrival at the edge is not deliberate. It is armed by being seen beyond the edge.
        if (inside_window && !from_inside) || (!inside_window && !past) {
            self.armed = false;
        }
        if inside && x > PEEK_EDGE {
            self.armed = true;
        }
        self.crossing = inside || past;
        let over_sidebar = (inside && x <= self.width) || past;
        self.off_sidebar = !over_sidebar;
        let at_edge = self.armed && ((inside && x <= PEEK_EDGE) || past);

        if !self.shown {
            if !at_edge {
                self.at_edge_since = None;
                return PeekAction::None;
            }
            if elapsed(&mut self.at_edge_since, now_ms) >= PEEK_DWELL_MS {
                self.shown = true;
                self.at_edge_since = None;
                self.away_since = None;
                return PeekAction::Show;
            }
            return PeekAction::None;
        }

        if self.field_focused || over_sidebar {
            self.away_since = None;
            return PeekAction::None;
        }
        if elapsed(&mut self.away_since, now_ms) >= PEEK_GRACE_MS {
            self.shown = false;
            self.away_since = None;
            self.at_edge_since = None;
            return PeekAction::Hide;
        }
        PeekAction::None
    }
}

/// How far down the left edge, in points, the window's buttons reach in full screen (Search's
/// Fold.swift, #241).
pub const FULL_SCREEN_BUTTONS_H: f32 = 60.;

/// What one pointer report asks of the window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// Show or hide the peek (or nothing).
    pub action: PeekAction,
    /// A dwell or a grace is running and no timer is: start one (reports every ~50 ms until
    /// [`Reporter::tick`] says stop). True once per timer, not on every report.
    pub start_timer: bool,
}

/// The window's side of the peek: a [`Peek`] plus what the machine leaves to its caller. It
/// remembers where the previous report was (the machine's `from_inside`), applies the full-screen
/// rule (the top of the left edge is not the edge), ignores reports while the peek is not wanted
/// (the sidebar is in the layout, or the tabs are on top), and tracks whether a timer runs, so an
/// idle window has none. No GPUI, no clock: the caller passes the time.
#[derive(Debug, Clone)]
pub struct Reporter {
    pub peek: Peek,
    /// The peek is wanted now: Left mode and the sidebar is not in the layout.
    enabled: bool,
    full_screen: bool,
    last_inside: bool,
    timer_running: bool,
}

impl Reporter {
    pub fn new(width: f32) -> Reporter {
        Reporter {
            peek: Peek::new(width),
            enabled: false,
            full_screen: false,
            last_inside: false,
            timer_running: false,
        }
    }

    /// Where things stand after a frame: whether the peek is wanted at all, whether the window is
    /// in full screen, and the sidebar's width. Turning it off forgets a peek that was out (the
    /// caller hides the overlay when `Peek::is_shown` was true).
    pub fn set_wanted(&mut self, enabled: bool, full_screen: bool, width: f32) {
        self.full_screen = full_screen;
        self.peek.set_width(width);
        if self.enabled && !enabled {
            self.peek.set_shown(false);
            self.timer_running = false;
        }
        self.enabled = enabled;
    }

    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// The pointer is at (`x`, `y`) points from the window's top-left, `inside` the window or not,
    /// at `now_ms`.
    pub fn report(&mut self, x: f32, y: f32, inside: bool, now_ms: u64) -> Outcome {
        if !self.enabled {
            return Outcome {
                action: PeekAction::None,
                start_timer: false,
            };
        }
        // In full screen the top of the left edge belongs to the window's buttons: it is not
        // the edge, and a sidebar that came out there would cover them.
        let buttons = self.full_screen
            && !self.peek.is_shown()
            && x.is_finite()
            && x <= PEEK_EDGE
            && y < FULL_SCREEN_BUTTONS_H;
        let inside = inside && !buttons;
        let from_inside = self.last_inside;
        self.last_inside = inside;
        let action = self.peek.on_pointer(x, inside, from_inside, now_ms);
        let start_timer = self.peek.pending() && !self.timer_running;
        if start_timer {
            self.timer_running = true;
        }
        Outcome {
            action,
            start_timer,
        }
    }

    /// The timer's report. `keep` says whether the timer goes on: false once nothing is pending,
    /// and then the next `report` that has something pending starts a new one.
    pub fn tick(&mut self, x: f32, y: f32, inside: bool, now_ms: u64) -> (PeekAction, bool) {
        let action = self.report(x, y, inside, now_ms).action;
        let keep = self.enabled && self.peek.pending();
        if !keep {
            self.timer_running = false;
        }
        (action, keep)
    }

    /// The address field has the keyboard, or lets go. Returns whether a timer should start (the
    /// grace begins when the field lets go of a peek the pointer has left).
    pub fn field_focused(&mut self, focused: bool) -> bool {
        self.peek.set_field_focused(focused);
        let start = self.enabled && self.peek.pending() && !self.timer_running;
        if start {
            self.timer_running = true;
        }
        start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const WIDTH: f32 = 240.;

    /// A peek that is out, as the person left it after resting at the edge.
    fn shown() -> Peek {
        let mut peek = Peek::new(WIDTH);
        assert_eq!(peek.on_pointer(300., true, true, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(1., true, true, 10), PeekAction::None);
        assert_eq!(
            peek.on_pointer(1., true, true, 10 + PEEK_DWELL_MS),
            PeekAction::Show
        );
        assert!(peek.is_shown());
        peek
    }

    /// A hidden machine whose pointer has been in the middle of the window (so it is armed).
    fn armed() -> Peek {
        let mut peek = Peek::new(WIDTH);
        assert_eq!(peek.on_pointer(300., true, true, 0), PeekAction::None);
        peek
    }

    #[test]
    fn rest_at_the_edge_shows_after_dwell() {
        let mut peek = Peek::new(WIDTH);
        // The pointer comes from the middle of the window and stops at the edge at t = 100.
        assert_eq!(peek.on_pointer(400., true, true, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(2., true, true, 100), PeekAction::None);
        assert_eq!(peek.on_pointer(2., true, true, 249), PeekAction::None);
        assert!(!peek.is_shown());
        assert_eq!(peek.on_pointer(2., true, true, 250), PeekAction::Show);
        assert!(peek.is_shown());
        // It is said once.
        assert_eq!(peek.on_pointer(2., true, true, 900), PeekAction::None);

        // Brushing the edge and moving on is not resting: the count starts again on return.
        let mut peek = Peek::new(WIDTH);
        assert_eq!(peek.on_pointer(400., true, true, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(3., true, true, 1000), PeekAction::None);
        assert_eq!(peek.on_pointer(60., true, true, 1100), PeekAction::None);
        assert_eq!(peek.on_pointer(3., true, true, 1200), PeekAction::None);
        assert_eq!(peek.on_pointer(3., true, true, 1349), PeekAction::None);
        assert_eq!(peek.on_pointer(3., true, true, 1350), PeekAction::Show);

        // The edge is `PEEK_EDGE` wide and no wider.
        let mut peek = Peek::new(WIDTH);
        assert_eq!(peek.on_pointer(400., true, true, 0), PeekAction::None);
        assert_eq!(
            peek.on_pointer(PEEK_EDGE + 1., true, true, 100),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(PEEK_EDGE + 1., true, true, 5000),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(PEEK_EDGE, true, true, 6000),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(PEEK_EDGE, true, true, 6000 + PEEK_DWELL_MS),
            PeekAction::Show
        );
    }

    #[test]
    fn the_edge_is_six_points_wide() {
        // As Search's (Fold.swift): 6 points, and not a hair more.
        let mut peek = armed();
        assert_eq!(peek.on_pointer(6.5, true, true, 100), PeekAction::None);
        assert_eq!(peek.on_pointer(6.5, true, true, 5000), PeekAction::None);
        assert_eq!(peek.on_pointer(6., true, true, 6000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(6., true, true, 6000 + PEEK_DWELL_MS),
            PeekAction::Show
        );
    }

    #[test]
    fn crossing_to_another_display_does_not_show() {
        let mut peek = Peek::new(WIDTH);
        // The pointer arrives from outside the window, at the edge, and stays there.
        assert_eq!(peek.on_pointer(0., true, false, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(0., true, true, 100), PeekAction::None);
        assert_eq!(peek.on_pointer(0., true, true, 1000), PeekAction::None);
        assert!(!peek.is_shown());
        // Going out the other way, through the edge, shows nothing either.
        let mut peek = Peek::new(WIDTH);
        assert_eq!(peek.on_pointer(80., true, true, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(2., true, true, 10), PeekAction::None);
        assert_eq!(peek.on_pointer(-30., false, true, 20), PeekAction::None);
        assert_eq!(peek.on_pointer(-300., false, false, 1000), PeekAction::None);
        assert!(!peek.is_shown());
        // And back from the other display onto the edge, resting there, shows nothing: the
        // person had been inside before, but this arrival is from outside.
        assert_eq!(peek.on_pointer(0., true, false, 2000), PeekAction::None);
        assert_eq!(peek.on_pointer(0., true, true, 2100), PeekAction::None);
        assert_eq!(
            peek.on_pointer(0., true, true, 2000 + 10 * PEEK_DWELL_MS),
            PeekAction::None
        );
        assert!(!peek.is_shown());
        // Just outside the edge, but not got to from the window: a pointer on the other display
        // that rests there is not reaching for the sidebar.
        let mut peek = armed();
        assert_eq!(peek.on_pointer(-300., false, false, 100), PeekAction::None);
        assert_eq!(peek.on_pointer(-10., false, false, 200), PeekAction::None);
        assert_eq!(
            peek.on_pointer(-10., false, false, 200 + 10 * PEEK_DWELL_MS),
            PeekAction::None
        );
        assert!(!peek.is_shown());
        // Came in at the edge from outside, then went back out past it: never deliberate.
        let mut peek = Peek::new(WIDTH);
        assert_eq!(peek.on_pointer(0., true, false, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(-10., false, true, 100), PeekAction::None);
        assert_eq!(
            peek.on_pointer(-10., false, false, 100 + 10 * PEEK_DWELL_MS),
            PeekAction::None
        );
        assert!(!peek.is_shown());
        // A pointer that came in, went into the window and returned to the edge is deliberate.
        let mut peek = Peek::new(WIDTH);
        assert_eq!(peek.on_pointer(0., true, false, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(300., true, true, 50), PeekAction::None);
        assert_eq!(peek.on_pointer(1., true, true, 100), PeekAction::None);
        assert_eq!(
            peek.on_pointer(1., true, true, 100 + PEEK_DWELL_MS),
            PeekAction::Show
        );
    }

    #[test]
    fn leaving_hides_after_grace() {
        let mut peek = shown();
        // Over the sidebar nothing happens, however long.
        assert_eq!(peek.on_pointer(200., true, true, 2000), PeekAction::None);
        assert_eq!(peek.on_pointer(240., true, true, 9000), PeekAction::None);
        // Past its right edge at t = 10 000: it goes after the grace, not before.
        assert_eq!(peek.on_pointer(241., true, true, 10_000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(600., true, true, 10_000 + PEEK_GRACE_MS - 1),
            PeekAction::None
        );
        assert!(peek.is_shown());
        assert_eq!(
            peek.on_pointer(600., true, true, 10_000 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
        assert!(!peek.is_shown());
        // Said once, and the next rest at the edge needs a new dwell.
        assert_eq!(peek.on_pointer(600., true, true, 11_000), PeekAction::None);
        assert_eq!(peek.on_pointer(1., true, true, 12_000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(1., true, true, 12_000 + PEEK_DWELL_MS),
            PeekAction::Show
        );

        // Leaving the window is leaving.
        let mut peek = shown();
        assert_eq!(peek.on_pointer(-50., false, true, 5000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(-50., false, false, 5000 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
    }

    #[test]
    fn returning_within_grace_keeps_it() {
        let mut peek = shown();
        assert_eq!(peek.on_pointer(500., true, true, 1000), PeekAction::None);
        // Back over the sidebar before the grace is out: it stays, and stays however long after.
        assert_eq!(
            peek.on_pointer(100., true, true, 1000 + PEEK_GRACE_MS - 100),
            PeekAction::None
        );
        assert_eq!(peek.on_pointer(100., true, true, 1500), PeekAction::None);
        assert_eq!(peek.on_pointer(100., true, true, 3000), PeekAction::None);
        assert!(peek.is_shown());
        // The count starts again with a new departure, not from the first one.
        assert_eq!(peek.on_pointer(500., true, true, 3100), PeekAction::None);
        assert_eq!(
            peek.on_pointer(500., true, true, 3100 + PEEK_GRACE_MS - 1),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(500., true, true, 3100 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
    }

    #[test]
    fn field_focus_keeps_it_open() {
        let mut peek = shown();
        peek.set_field_focused(true);
        // Away for a long time, outside the window too: never `Hide` while the field has focus.
        assert_eq!(peek.on_pointer(700., true, true, 1000), PeekAction::None);
        assert_eq!(peek.on_pointer(700., true, true, 60_000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(-90., false, true, 120_000),
            PeekAction::None
        );
        assert!(peek.is_shown());
        // The field lets go: the grace starts at the next report, not at t = 1000.
        peek.set_field_focused(false);
        assert_eq!(peek.on_pointer(700., true, true, 130_000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(700., true, true, 130_000 + PEEK_GRACE_MS - 1),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(700., true, true, 130_000 + PEEK_GRACE_MS),
            PeekAction::Hide
        );

        // A focused field does not make a hidden sidebar come out.
        let mut peek = Peek::new(WIDTH);
        peek.set_field_focused(true);
        assert_eq!(peek.on_pointer(400., true, true, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(500., true, true, 5000), PeekAction::None);
        assert!(!peek.is_shown());
    }

    #[test]
    fn a_pointer_that_is_not_a_number_is_away() {
        // A report with no usable position never shows and never keeps (R5: no panic, no hang).
        let mut peek = Peek::new(WIDTH);
        assert_eq!(peek.on_pointer(400., true, true, 0), PeekAction::None);
        assert_eq!(peek.on_pointer(f32::NAN, true, true, 100), PeekAction::None);
        assert_eq!(
            peek.on_pointer(f32::NAN, true, true, 100 + PEEK_DWELL_MS * 10),
            PeekAction::None
        );
        let mut peek = shown();
        assert_eq!(
            peek.on_pointer(f32::NAN, true, true, 5000),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(f32::INFINITY, true, true, 5000 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
        // A clock that goes backwards is not an elapsed time.
        let mut peek = shown();
        assert_eq!(peek.on_pointer(600., true, true, 9000), PeekAction::None);
        assert_eq!(peek.on_pointer(600., true, true, 100), PeekAction::None);
    }

    #[test]
    fn overshoot_counts_when_it_came_from_the_window() {
        // Flung at the edge of a window that is not at the screen's edge: the pointer sails past
        // it and rests just outside. It came from the window, so that is the edge.
        let mut peek = armed();
        assert_eq!(peek.on_pointer(-10., false, true, 100), PeekAction::None);
        assert!(peek.pending());
        // The next reports see it outside, coming from outside: it is still the one pointer that
        // left the window by the edge.
        assert_eq!(
            peek.on_pointer(-10., false, false, 100 + PEEK_DWELL_MS - 1),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(-10., false, false, 100 + PEEK_DWELL_MS),
            PeekAction::Show
        );
        assert!(peek.is_shown());

        // The zone is `PEEK_OVERSHOOT` wide: just inside it counts, its limit does not.
        let mut peek = armed();
        assert_eq!(
            peek.on_pointer(-(PEEK_OVERSHOOT - 1.), false, true, 100),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(-(PEEK_OVERSHOOT - 1.), false, true, 100 + PEEK_DWELL_MS),
            PeekAction::Show
        );
        let mut peek = armed();
        assert_eq!(
            peek.on_pointer(-PEEK_OVERSHOOT, false, true, 100),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(-PEEK_OVERSHOOT, false, true, 100 + 10 * PEEK_DWELL_MS),
            PeekAction::None
        );
        assert!(!peek.is_shown());

        // Flung on through the zone, it never rested there.
        let mut peek = armed();
        assert_eq!(peek.on_pointer(-10., false, true, 100), PeekAction::None);
        assert_eq!(peek.on_pointer(-400., false, false, 140), PeekAction::None);
        assert_eq!(peek.on_pointer(-400., false, false, 5000), PeekAction::None);
        assert!(!peek.is_shown());
        // And above or below the window (the caller says `inside_window = false` with x >= 0)
        // is not beside it.
        let mut peek = armed();
        assert_eq!(peek.on_pointer(3., false, true, 100), PeekAction::None);
        assert_eq!(peek.on_pointer(3., false, true, 5000), PeekAction::None);
        assert!(!peek.is_shown());
    }

    #[test]
    fn shown_and_resting_just_outside_it_stays() {
        // The twin: while the sidebar is out, a pointer just past the edge is still on it.
        let mut peek = shown();
        assert_eq!(peek.on_pointer(-10., false, true, 5000), PeekAction::None);
        assert!(!peek.pending());
        assert_eq!(
            peek.on_pointer(-10., false, false, 5000 + 10 * PEEK_GRACE_MS),
            PeekAction::None
        );
        assert!(peek.is_shown());
        // Further out it is away, and the grace counts from there.
        assert_eq!(
            peek.on_pointer(-100., false, false, 20_000),
            PeekAction::None
        );
        assert!(peek.pending());
        assert_eq!(
            peek.on_pointer(-100., false, false, 20_000 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
        // From outside (another display) a pointer just past the edge is away, not on it.
        let mut peek = shown();
        assert_eq!(peek.on_pointer(-300., false, false, 100), PeekAction::None);
        assert_eq!(peek.on_pointer(-10., false, false, 200), PeekAction::None);
        assert_eq!(
            peek.on_pointer(-10., false, false, 200 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
    }

    #[test]
    fn set_shown_false_lets_the_edge_show_it_again() {
        // ⌘S (or a failed overlay) put the sidebar away; the machine did not say `Hide`.
        let mut peek = shown();
        peek.set_shown(false);
        assert!(!peek.is_shown());
        assert_eq!(peek.on_pointer(2., true, true, 1000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(2., true, true, 1000 + PEEK_DWELL_MS),
            PeekAction::Show
        );
        // A count that was running does not carry over: it starts again.
        let mut peek = armed();
        assert_eq!(peek.on_pointer(2., true, true, 1000), PeekAction::None);
        assert!(peek.pending());
        peek.set_shown(false);
        assert!(!peek.pending());
        assert_eq!(
            peek.on_pointer(2., true, true, 1000 + PEEK_DWELL_MS),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(2., true, true, 1000 + 2 * PEEK_DWELL_MS),
            PeekAction::Show
        );
    }

    #[test]
    fn set_shown_true_lets_the_pointer_close_it() {
        // ⌘L opened the sidebar for the field: the machine never said `Show`. When the field lets
        // go, a departure closes it.
        let mut peek = armed();
        peek.set_field_focused(true);
        peek.set_shown(true);
        assert!(peek.is_shown());
        assert_eq!(peek.on_pointer(700., true, true, 1000), PeekAction::None);
        assert_eq!(peek.on_pointer(700., true, true, 9000), PeekAction::None);
        peek.set_field_focused(false);
        assert_eq!(peek.on_pointer(700., true, true, 10_000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(700., true, true, 10_000 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
        // A count that was running does not carry over: it starts again.
        let mut peek = shown();
        assert_eq!(peek.on_pointer(700., true, true, 1000), PeekAction::None);
        peek.set_shown(true);
        assert_eq!(
            peek.on_pointer(700., true, true, 1000 + PEEK_GRACE_MS),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(700., true, true, 1000 + 2 * PEEK_GRACE_MS),
            PeekAction::Hide
        );
    }

    #[test]
    fn the_grace_does_not_start_while_the_field_has_focus_and_letting_go_does_not_end_it() {
        // Away at t = 1000 (the grace starts), then the field takes focus and lets go with no
        // report in between: the next report must not find a grace that ran out meanwhile.
        let mut peek = shown();
        assert_eq!(peek.on_pointer(700., true, true, 1000), PeekAction::None);
        peek.set_field_focused(true);
        peek.set_field_focused(false);
        assert_eq!(
            peek.on_pointer(700., true, true, 1000 + PEEK_GRACE_MS),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(700., true, true, 1000 + 2 * PEEK_GRACE_MS),
            PeekAction::Hide
        );
    }

    #[test]
    fn pending_says_when_a_report_is_owed() {
        // Hidden: only while the pointer rests at the edge, until it shows.
        let mut peek = armed();
        assert!(!peek.pending());
        assert_eq!(peek.on_pointer(2., true, true, 100), PeekAction::None);
        assert!(peek.pending());
        assert_eq!(peek.on_pointer(60., true, true, 120), PeekAction::None);
        assert!(!peek.pending(), "it moved on: nothing is due");
        assert_eq!(peek.on_pointer(2., true, true, 200), PeekAction::None);
        assert_eq!(
            peek.on_pointer(2., true, true, 200 + PEEK_DWELL_MS),
            PeekAction::Show
        );
        assert!(!peek.pending(), "over the sidebar: nothing is due");
        // Shown: while the pointer is away, until it hides or comes back.
        assert_eq!(peek.on_pointer(700., true, true, 1000), PeekAction::None);
        assert!(peek.pending());
        assert_eq!(peek.on_pointer(100., true, true, 1100), PeekAction::None);
        assert!(!peek.pending());
        assert_eq!(peek.on_pointer(700., true, true, 2000), PeekAction::None);
        assert_eq!(
            peek.on_pointer(700., true, true, 2000 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
        assert!(!peek.pending(), "hidden, the pointer far from the edge");
        // The field keeps it open: no timer while it has focus, one again when it lets go (the
        // pointer is still away, and a resting pointer sends no report to start the grace).
        let mut peek = shown();
        peek.set_field_focused(true);
        assert_eq!(peek.on_pointer(700., true, true, 1000), PeekAction::None);
        assert!(!peek.pending());
        peek.set_field_focused(false);
        assert!(peek.pending());
    }

    #[test]
    fn a_pointer_with_no_position_never_shows_and_never_keeps() {
        // Minus infinity is not "at the edge" however far left it is (R5: no panic, no hang).
        let mut peek = armed();
        for inside in [true, false] {
            assert_eq!(
                peek.on_pointer(f32::NEG_INFINITY, inside, true, 100),
                PeekAction::None
            );
            assert_eq!(
                peek.on_pointer(f32::NEG_INFINITY, inside, true, 100 + 10 * PEEK_DWELL_MS),
                PeekAction::None
            );
        }
        assert!(!peek.is_shown());
        let mut peek = shown();
        assert_eq!(
            peek.on_pointer(f32::NEG_INFINITY, true, true, 5000),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(f32::NEG_INFINITY, true, true, 5000 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
    }

    #[test]
    fn a_clock_that_goes_back_restarts_the_count() {
        // The grace: away since 9000, a report at 100 (the clock jumped), then the grace counts
        // from there, not from a time that has not come yet.
        let mut peek = shown();
        assert_eq!(peek.on_pointer(600., true, true, 9000), PeekAction::None);
        assert_eq!(peek.on_pointer(600., true, true, 100), PeekAction::None);
        assert_eq!(
            peek.on_pointer(600., true, true, 100 + PEEK_GRACE_MS - 1),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(600., true, true, 100 + PEEK_GRACE_MS),
            PeekAction::Hide
        );
        // The dwell, the same.
        let mut peek = armed();
        assert_eq!(peek.on_pointer(2., true, true, 9000), PeekAction::None);
        assert_eq!(peek.on_pointer(2., true, true, 100), PeekAction::None);
        assert_eq!(
            peek.on_pointer(2., true, true, 100 + PEEK_DWELL_MS - 1),
            PeekAction::None
        );
        assert_eq!(
            peek.on_pointer(2., true, true, 100 + PEEK_DWELL_MS),
            PeekAction::Show
        );
    }

    // ---- the window's side of the peek (`Reporter`) ----

    fn reporter() -> Reporter {
        let mut r = Reporter::new(WIDTH);
        r.set_wanted(true, false, WIDTH);
        r
    }

    /// A rest at the edge: one timer is owed, and the ticks end in a Show after the dwell; the timer
    /// stops once nothing is pending.
    #[test]
    fn a_rest_at_the_edge_owes_one_timer_and_ends_in_a_show() {
        let mut r = reporter();
        // The pointer is seen beyond the edge, then comes to rest at it.
        assert_eq!(r.report(300., 200., true, 0).start_timer, false);
        let first = r.report(2., 200., true, 10);
        assert_eq!((first.action, first.start_timer), (PeekAction::None, true));
        // A second report while the timer runs asks for no second timer.
        assert!(!r.report(2., 200., true, 20).start_timer);
        assert_eq!(r.tick(2., 200., true, 100), (PeekAction::None, true));
        let (action, keep) = r.tick(2., 200., true, 10 + PEEK_DWELL_MS);
        assert_eq!(action, PeekAction::Show);
        // Shown with the pointer over the sidebar: nothing pending, the timer ends.
        assert!(!keep);
        assert!(r.peek.is_shown());
        // The pointer leaves for the page: a grace is pending, a new timer starts and ends in Hide.
        let out = r.report(700., 200., true, 1000);
        assert_eq!((out.action, out.start_timer), (PeekAction::None, true));
        assert_eq!(r.tick(700., 200., true, 1200), (PeekAction::None, true));
        assert_eq!(
            r.tick(700., 200., true, 1000 + PEEK_GRACE_MS),
            (PeekAction::Hide, false)
        );
        assert!(!r.peek.is_shown());
    }

    /// Nothing runs while the peek is not wanted: the sidebar is in the layout, or the tabs are on
    /// top. Wanting it again starts from nothing; not wanting it drops a peek that was out.
    #[test]
    fn reports_are_ignored_while_the_peek_is_not_wanted() {
        let mut r = Reporter::new(WIDTH);
        assert!(!r.is_enabled());
        for t in [0, 10, 500, 1000] {
            let out = r.report(1., 200., true, t);
            assert_eq!((out.action, out.start_timer), (PeekAction::None, false));
        }
        assert!(!r.field_focused(true));
        r.set_wanted(true, false, WIDTH);
        assert_eq!(r.report(300., 200., true, 2000).action, PeekAction::None);
        r.report(1., 200., true, 2010);
        assert_eq!(
            r.tick(1., 200., true, 2010 + PEEK_DWELL_MS).0,
            PeekAction::Show
        );
        // The sidebar unfolds (⌘S, ⌘L): the peek that was out is forgotten, timer and all.
        r.set_wanted(false, false, WIDTH);
        assert!(!r.peek.is_shown());
        assert_eq!(r.report(700., 200., true, 9000).action, PeekAction::None);
    }

    /// The top of the left edge is the window's buttons in full screen: not the edge.
    #[test]
    fn in_full_screen_the_top_of_the_left_edge_does_not_show_the_sidebar() {
        let mut r = Reporter::new(WIDTH);
        r.set_wanted(true, true, WIDTH);
        r.report(300., 300., true, 0);
        // At the edge but in the top 60 points: it never shows, however long.
        for t in [10, 200, 400, 5000] {
            let out = r.report(1., FULL_SCREEN_BUTTONS_H - 1., true, t);
            assert_eq!(out.action, PeekAction::None);
        }
        assert!(!r.peek.is_shown());
        // Lower on the edge it does, with the dwell. (The pointer was seen beyond the edge first.)
        r.report(300., 400., true, 6000);
        r.report(1., FULL_SCREEN_BUTTONS_H, true, 6010);
        assert_eq!(
            r.tick(1., FULL_SCREEN_BUTTONS_H, true, 6010 + PEEK_DWELL_MS)
                .0,
            PeekAction::Show
        );
        // Out of full screen the top of the edge is the edge again.
        let mut r = Reporter::new(WIDTH);
        r.set_wanted(true, false, WIDTH);
        r.report(300., 30., true, 0);
        r.report(1., 30., true, 10);
        assert_eq!(
            r.tick(1., 30., true, 10 + PEEK_DWELL_MS).0,
            PeekAction::Show
        );
    }

    /// A pointer that comes back from outside the window onto the edge is not a person reaching for
    /// it (the previous report decides, as the machine's `from_inside`).
    #[test]
    fn a_pointer_back_from_outside_onto_the_edge_shows_nothing() {
        let mut r = reporter();
        r.report(300., 200., true, 0);
        r.report(-200., 200., false, 100);
        r.report(1., 200., true, 200);
        r.report(1., 200., true, 400);
        assert_eq!(r.tick(1., 200., true, 5000).0, PeekAction::None);
        assert!(!r.peek.is_shown());
    }

    /// The field letting go of a peek the pointer has left starts the grace, and a timer for it.
    #[test]
    fn the_field_letting_go_owes_a_timer() {
        let mut r = reporter();
        r.report(300., 200., true, 0);
        r.report(1., 200., true, 10);
        assert_eq!(
            r.tick(1., 200., true, 10 + PEEK_DWELL_MS).0,
            PeekAction::Show
        );
        assert!(!r.field_focused(true));
        // The pointer goes off the sidebar while the field has the keyboard: no timer needed.
        assert!(!r.report(700., 200., true, 1000).start_timer);
        // The field lets go: the grace is due, so a timer starts.
        assert!(r.field_focused(false));
        assert!(!r.field_focused(false));
        assert_eq!(
            r.tick(700., 200., true, 1000 + PEEK_GRACE_MS + 50),
            (PeekAction::None, true)
        );
    }
}
