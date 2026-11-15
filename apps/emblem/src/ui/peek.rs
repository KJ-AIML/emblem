//! The peek: a folded sidebar comes out when the pointer rests at the window's left edge, and goes
//! when the pointer has been away from it for a moment (P3c Task 4).
//!
//! This is only the state machine. It knows no window and no clock: the caller reports where the
//! pointer is (`on_pointer`, on a mouse move and again on a timer while a decision is pending,
//! because a resting pointer sends no moves) and acts on what it says.
//!
//! - **Show.** The pointer has stayed within `PEEK_EDGE` points of the left edge for
//!   `PEEK_DWELL_MS`. Passing through the edge does not count, and neither does arriving at it
//!   from outside the window (a pointer crossing from another display, or from the desktop): that
//!   pointer must first move into the window and come back, so it is a person who means it.
//! - **Hide.** The pointer has been off the sidebar (further right than its width, or outside the
//!   window) for `PEEK_GRACE_MS`. Coming back within that time keeps it, and a new departure
//!   starts a new count.
//! - **Field focus** keeps it open: while the address field has the keyboard the machine never says
//!   `Hide`. When the field lets go, the grace starts from the next report, not from a time the
//!   pointer left long before.

#![allow(dead_code, reason = "wired by the window at integration")]

/// How close to the window's left edge, in points, the pointer counts as at the edge.
pub const PEEK_EDGE: f32 = 4.;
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
    /// While hidden: when the pointer reached the edge (and has stayed there since).
    at_edge_since: Option<u64>,
    /// While shown: when the pointer left the sidebar (and has stayed off it since).
    away_since: Option<u64>,
}

impl Peek {
    /// A peek for a sidebar `width` points wide (a width that is not a number counts as none).
    pub fn new(width: f32) -> Peek {
        Peek {
            width: if width.is_finite() { width.max(0.) } else { 0. },
            shown: false,
            field_focused: false,
            armed: false,
            at_edge_since: None,
            away_since: None,
        }
    }

    /// The sidebar is `width` points wide now (the person dragged its edge).
    pub fn set_width(&mut self, width: f32) {
        self.width = if width.is_finite() { width.max(0.) } else { 0. };
    }

    /// The sidebar is out (the last report said `Show` and none has said `Hide` since).
    pub fn is_shown(&self) -> bool {
        self.shown
    }

    /// The address field has the keyboard, or has let go of it.
    pub fn set_field_focused(&mut self, focused: bool) {
        self.field_focused = focused;
        if focused {
            // Nothing was pending: whatever time the pointer had been away does not count.
            self.away_since = None;
        }
    }

    /// The pointer is at `x` points from the window's left edge at `now_ms`. `inside_window` is
    /// where it is now; `from_inside` is whether its previous position was inside the window too
    /// (false when it has just come in).
    pub fn on_pointer(
        &mut self,
        x: f32,
        inside_window: bool,
        from_inside: bool,
        now_ms: u64,
    ) -> PeekAction {
        // A position that is not a number is nowhere (R5: nothing here may panic or hang).
        let here = inside_window && x.is_finite();
        // A pointer that has just come in, or is outside, has not been seen inside yet: its
        // arrival at the edge is not deliberate. It is armed by being seen beyond the edge.
        if !inside_window || !from_inside {
            self.armed = false;
        }
        if here && x > PEEK_EDGE {
            self.armed = true;
        }

        if !self.shown {
            if here && x <= PEEK_EDGE && self.armed {
                let since = *self.at_edge_since.get_or_insert(now_ms);
                if now_ms.saturating_sub(since) >= PEEK_DWELL_MS {
                    self.shown = true;
                    self.at_edge_since = None;
                    self.away_since = None;
                    return PeekAction::Show;
                }
            } else {
                self.at_edge_since = None;
            }
            return PeekAction::None;
        }

        if self.field_focused || (here && x <= self.width) {
            self.away_since = None;
            return PeekAction::None;
        }
        let since = *self.away_since.get_or_insert(now_ms);
        if now_ms.saturating_sub(since) >= PEEK_GRACE_MS {
            self.shown = false;
            self.away_since = None;
            self.at_edge_since = None;
            return PeekAction::Hide;
        }
        PeekAction::None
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
}
