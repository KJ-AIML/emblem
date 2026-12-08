//! Moving between Spaces: how the sidebar changes (`Settings::space_motion`).
//!
//! **The model.** Plain data and arithmetic, no GPUI: every number a frame draws is a function of
//! this state and a time, so each rule is a unit test (the `PageModel` pattern of `newtab.rs`).
//! The window owns one `Motion`, tells it about every frame (`Motion::frame`), and draws the
//! `Pose` it gets back; a `Pose` of `None` is the plain sidebar, drawn as it was before this file.
//!
//! **What moves.** Only the sidebar's middle (the pinned tiles and the list of tabs), the name in
//! the top row's button, and the window's frame colours. The page is a native web view and shows
//! the new Space's tab at once, whatever the sidebar does.
//!
//! **Layers.** A pose has the *live* layer, the tabs of the Space the state is in, and at most one
//! *other* layer, the tabs of a Space that is parked: the one just left (after a change), or the
//! neighbour a swipe is pulling in (during one). Offsets are fractions of the sidebar's width:
//! `0` is in place, `1` is a whole width to the right, and the two layers always sit side by side,
//! one width apart, so nothing ever shows a gap.
//!
//! - **Slide**: after the change the old tabs go out and the new ones come in from the side the
//!   person went (`Way`), 260 ms, ease-out.
//! - **Fade**: both layers stay put and cross-fade, the name rolls up or down and a wash of the new
//!   Space's colour spreads from the side the person went, 420 ms.
//! - **Follow**: during a two-finger swipe the live layer moves with the fingers and the
//!   neighbour comes in beside it (`Drag`). On release the swipe commits (past 35% of the width,
//!   or a short fast flick) and the change carries on from where the fingers were
//!   (`Motion::commit`), or it springs back to where it was (`Motion::cancel`).
//!
//! **When nothing plays**: the motion is `None`, the system asks for reduced motion (`still`),
//! the `spaces` flag is off, there is no Space the person left (it was deleted), or the change is
//! not between two Spaces. The Space then changes at once, as it always did.

use std::time::{Duration, Instant};

pub use emblem_blueprint::SpaceMotion;
use emblem_primitives::SpaceId;

/// Slide: how long the tabs take to change places.
pub const SLIDE: Duration = Duration::from_millis(260);
/// Fade: how long the cross-fade, the roll and the wash take.
pub const FADE: Duration = Duration::from_millis(420);
/// Follow, after the fingers let go: the least and most the rest of the way takes (shorter when
/// little is left).
pub const SETTLE_MIN: Duration = Duration::from_millis(110);
pub const SETTLE_MAX: Duration = Duration::from_millis(260);

/// A swipe that ends at least this far across (a fraction of the width) goes on to the next Space.
pub const COMMIT_AT: f32 = 0.35;
/// A flick that is at least this fast (points a second) and has gone `FLICK_MIN` points goes on
/// even short of the middle.
pub const FLICK_SPEED: f32 = 500.;
pub const FLICK_MIN: f32 = 24.;
/// Only the last stretch of the swipe counts toward its speed.
const SPEED_WINDOW: Duration = Duration::from_millis(80);
/// How far the fingers must have moved before the swipe is said to be sideways or up and down.
const LOCK_AFTER: f32 = 6.;
/// More sideways than this much over up-and-down is a swipe; less and the list scrolls.
const SIDEWAYS_OVER: f32 = 1.5;
/// A gesture is over when no event has come for this long (a mouse wheel has no phases; a
/// trackpad's momentum events keep coming after the fingers lift and are not part of the swipe).
pub const GESTURE_GAP: Duration = Duration::from_millis(120);

/// Which way the person went. `Next`: the content moves left and the new tabs come from the
/// right. `Prev`: the other way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Way {
    Next,
    Prev,
}

impl Way {
    /// The way from the Space at `from` to the one at `to` in the list (their positions): later in
    /// the list is `Next`.
    pub fn between(from: usize, to: usize) -> Way {
        if to > from { Way::Next } else { Way::Prev }
    }

    /// The side the new content comes from: `1` is the right.
    pub fn sign(self) -> f32 {
        match self {
            Way::Next => 1.,
            Way::Prev => -1.,
        }
    }

    /// The way a swipe went by how far the fingers moved sideways (`dx`, positive is right: the
    /// content follows the fingers, so right is the Space before).
    pub fn of_swipe(dx: f32) -> Way {
        if dx > 0. { Way::Prev } else { Way::Next }
    }
}

// ---- easing -------------------------------------------------------------------------------------

fn clamp01(x: f32) -> f32 {
    x.clamp(0., 1.)
}

/// Fast at first and settling gently: the way a thing that was pushed comes to rest.
pub fn out_cubic(x: f32) -> f32 {
    1. - (1. - clamp01(x)).powi(3)
}

/// Slow, quick, slow.
pub fn in_out_cubic(x: f32) -> f32 {
    let x = clamp01(x);
    if x < 0.5 {
        4. * x * x * x
    } else {
        1. - (-2. * x + 2.).powi(3) / 2.
    }
}

// ---- what a frame draws -------------------------------------------------------------------------

/// A layer of tabs that is not the live one.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Other {
    /// The Space whose tabs it shows (a parked strip).
    pub space: SpaceId,
    /// Its offset, a fraction of the sidebar's width.
    pub x: f32,
    pub alpha: f32,
}

/// The window's frame colours between the Space `from`'s accent and `to`'s: `t` is `0` for all
/// `from`, `1` for all `to`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Blend {
    pub from: SpaceId,
    pub to: SpaceId,
    pub t: f32,
}

/// The wash of the new Space's colour (Fade): a disc that spreads from one side.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Wash {
    /// The side it starts from: `1` is the right edge, `-1` the left.
    pub side: f32,
    /// Its radius as a fraction of the window's width.
    pub radius: f32,
    pub alpha: f32,
}

/// The name in the top row, between two Spaces (the sidebar draws it as `sidebar::NameSwap`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct NameChange {
    /// The Space whose name is leaving.
    pub from: SpaceId,
    /// `0` is all the old name, `1` all the new one.
    pub t: f32,
    pub way: Way,
    /// Fade rolls the name up or down; the others slide it sideways with the tabs.
    pub roll: bool,
}

/// Everything one frame of the animation draws.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pose {
    /// The live layer's offset (a fraction of the width) and opacity.
    pub live_x: f32,
    pub live_alpha: f32,
    pub other: Option<Other>,
    pub colour: Option<Blend>,
    pub wash: Option<Wash>,
    pub name: Option<NameChange>,
}

/// What the window made of a scroll on the sidebar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Took {
    /// Not Follow's business (another motion, or no other Space): the usual swipe reads it.
    Passed,
    /// Follow saw it and it is not a swipe sideways: the list scrolls.
    Idle,
    /// A swipe sideways that Follow is moving the list with: nothing else gets it.
    Taken,
}

// ---- a swipe under way ----------------------------------------------------------------------------

/// Where a scroll event is in its gesture (GPUI's `TouchPhase`, here so the model has no GPUI).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Phase {
    /// The fingers just touched down.
    Started,
    Moved,
    /// The fingers lifted (a trackpad's momentum events may follow and are not part of the swipe).
    Ended,
    /// The system took the gesture back.
    Cancelled,
}

/// Where a gesture is in being read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Lock {
    /// Too little has moved to say.
    Undecided,
    /// A swipe: the fingers are moving the list.
    Sideways,
    /// A scroll of the list, or a swipe that has been let go: not the swipe's.
    Left,
}

/// What a scroll event did to the swipe.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Fed {
    /// Not a swipe's: the list may scroll.
    Ignored,
    /// The list is being moved: redraw, and the event is the swipe's.
    Moved,
    /// The fingers let go with the list `x` points from the middle: carry on to `to`, or (`None`)
    /// spring back.
    Released { to: Option<Way>, x: f32 },
}

/// A two-finger swipe sideways on the sidebar, read for Follow: how far the list has been moved
/// (`x`, points, positive is right), and when to let go.
#[derive(Debug, Clone)]
pub struct Drag {
    lock: Lock,
    /// What came before the swipe was told apart from a scroll.
    seen_x: f32,
    seen_y: f32,
    x: f32,
    width: f32,
    /// The last event came from a trackpad (it says when the fingers lift) and not a wheel.
    precise: bool,
    last: Option<Instant>,
    /// `(when, x)` of the last events, for the speed at the end.
    trail: Vec<(Instant, f32)>,
}

impl Default for Drag {
    fn default() -> Self {
        Drag {
            lock: Lock::Left,
            seen_x: 0.,
            seen_y: 0.,
            x: 0.,
            width: 1.,
            precise: false,
            last: None,
            trail: Vec::new(),
        }
    }
}

/// How long a trackpad can say nothing before the swipe is let go anyway (it says when the fingers
/// lift; fingers resting on it say nothing, so this is long).
const PRECISE_PATIENCE: Duration = Duration::from_millis(900);

impl Drag {
    /// Is the list under the fingers?
    pub fn is_moving(&self) -> bool {
        self.lock == Lock::Sideways
    }

    /// How far it has been moved, in points.
    pub fn x(&self) -> f32 {
        if self.is_moving() { self.x } else { 0. }
    }

    /// Takes one scroll event: `delta` in points, `precise` when it is a trackpad's (a wheel's
    /// notches are turned into points by the caller), `width` the sidebar's.
    pub fn feed(
        &mut self,
        now: Instant,
        delta: (f32, f32),
        phase: Phase,
        precise: bool,
        width: f32,
    ) -> Fed {
        let (dx, dy) = delta;
        let gap = self
            .last
            .is_none_or(|at| now.saturating_duration_since(at) > GESTURE_GAP);
        if phase == Phase::Started || (gap && self.lock != Lock::Sideways) {
            *self = Drag {
                lock: Lock::Undecided,
                ..Drag::default()
            };
        }
        self.last = Some(now);
        self.precise = precise;
        self.width = width.max(1.);
        let over = matches!(phase, Phase::Ended | Phase::Cancelled);
        match self.lock {
            // A swipe that was let go: its momentum events are not a new swipe.
            Lock::Left => Fed::Ignored,
            Lock::Undecided => {
                self.seen_x += dx;
                self.seen_y += dy;
                if self.seen_x.abs() + self.seen_y.abs() < LOCK_AFTER {
                    if over {
                        self.lock = Lock::Left;
                    }
                    return Fed::Ignored;
                }
                if self.seen_x.abs() >= SIDEWAYS_OVER * self.seen_y.abs() {
                    self.lock = Lock::Sideways;
                    self.x = 0.;
                    let seen = self.seen_x;
                    self.advance(now, seen);
                    if over {
                        return self.release(phase == Phase::Cancelled);
                    }
                    Fed::Moved
                } else {
                    self.lock = Lock::Left;
                    Fed::Ignored
                }
            }
            Lock::Sideways => {
                self.advance(now, dx);
                if over {
                    self.release(phase == Phase::Cancelled)
                } else {
                    Fed::Moved
                }
            }
        }
    }

    /// A swipe that is still going when the events have stopped (a wheel's after `GESTURE_GAP`, a
    /// trackpad's after a long wait: its fingers lifting is an event) is let go.
    pub fn poll(&mut self, now: Instant) -> Option<Fed> {
        if self.lock != Lock::Sideways {
            return None;
        }
        let patience = if self.precise {
            PRECISE_PATIENCE
        } else {
            GESTURE_GAP
        };
        let quiet = self
            .last
            .is_none_or(|at| now.saturating_duration_since(at) >= patience);
        quiet.then(|| self.release(false))
    }

    /// Moves the list by `dx`, never more than a width either way.
    fn advance(&mut self, now: Instant, dx: f32) {
        self.x = (self.x + dx).clamp(-self.width, self.width);
        self.trail.push((now, self.x));
        self.trail
            .retain(|(at, _)| now.saturating_duration_since(*at) <= SPEED_WINDOW);
    }

    /// Lets go: says where to, if the swipe went far or fast enough (never when the system took the
    /// gesture back), and leaves the drag spent.
    fn release(&mut self, cancelled: bool) -> Fed {
        let (x, speed, width) = (self.x, self.speed(), self.width);
        self.lock = Lock::Left;
        self.x = 0.;
        self.trail.clear();
        Fed::Released {
            to: (!cancelled && goes_on(x, speed, width)).then(|| Way::of_swipe(x)),
            x,
        }
    }

    /// Points a second over the last stretch of the swipe, signed like `x`.
    fn speed(&self) -> f32 {
        match (self.trail.first(), self.trail.last()) {
            (Some((t0, x0)), Some((t1, x1))) if t1 > t0 => {
                (x1 - x0) / t1.saturating_duration_since(*t0).as_secs_f32()
            }
            _ => 0.,
        }
    }
}

/// Does a swipe let go at `x` points (signed), moving at `speed` points a second, in a sidebar
/// `width` wide, carry on to the next Space? Past `COMMIT_AT` of the width, or a flick the way it
/// went that has gone `FLICK_MIN`.
pub fn goes_on(x: f32, speed: f32, width: f32) -> bool {
    x.abs() >= COMMIT_AT * width.max(1.)
        || (x.abs() >= FLICK_MIN && speed.abs() >= FLICK_SPEED && x.signum() == speed.signum())
}

// ---- the animation ------------------------------------------------------------------------------

/// What the animation after a change is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Kind {
    /// The state went to `to` (from `from`) and the tabs travel: the old ones start at `x0`.
    Change {
        from: SpaceId,
        to: SpaceId,
        way: Way,
    },
    /// The swipe was let go short of the end: the list returns from `x0`, and the neighbour with it.
    Back { neighbour: SpaceId },
}

#[derive(Debug, Clone, Copy)]
struct Run {
    kind: Kind,
    mode: SpaceMotion,
    start: Instant,
    length: Duration,
    /// Where the layer that leaves (or comes back) starts, a fraction of the width.
    x0: f32,
}

impl Run {
    fn progress(&self, now: Instant) -> f32 {
        let spent = now.saturating_duration_since(self.start).as_secs_f32();
        clamp01(spent / self.length.as_secs_f32().max(0.001))
    }
}

/// The animation state of one window.
#[derive(Debug, Default)]
pub struct Motion {
    /// The Space the window was in on the last frame.
    seen: Option<SpaceId>,
    run: Option<Run>,
    /// The way the person went, said by whoever asked for the change (a swipe knows it better
    /// than the order of the list does when the list wraps round); read by the next change.
    hint: Option<Way>,
    pub drag: Drag,
}

impl Motion {
    /// The caller is about to ask for a change by `way`.
    pub fn hint(&mut self, way: Way) {
        self.hint = Some(way);
    }

    /// Is a frame under way, so the window must draw the next one too?
    pub fn is_busy(&self) -> bool {
        self.run.is_some() || self.drag.is_moving()
    }

    /// One frame. `current` is the Space the state is in, `mode` is what plays
    /// (`SpaceMotion::None` when nothing should: reduced motion, the flag off), `width` is the
    /// sidebar's and `lookup` knows the list of Spaces. Returns the pose to draw, if any.
    pub fn frame(
        &mut self,
        now: Instant,
        current: SpaceId,
        mode: SpaceMotion,
        width: f32,
        lookup: &dyn Lookup,
    ) -> Option<Pose> {
        let before = self.seen.replace(current);
        if mode == SpaceMotion::None {
            self.run = None;
            self.hint = None;
            self.drag = Drag::default();
            return None;
        }
        if let Some(from) = before.filter(|from| *from != current) {
            self.changed(now, from, current, mode, lookup);
        }
        if self.drag.is_moving() {
            return self.dragging(current, width, lookup);
        }
        let run = self.run?;
        // A swipe was carried on, but the Space never changed (the command refused): nothing plays.
        if matches!(run.kind, Kind::Change { from, .. } if from == current) {
            self.run = None;
            return None;
        }
        let p = run.progress(now);
        if p >= 1. {
            self.run = None;
            return None;
        }
        Some(pose_of(&run, p, now))
    }

    /// The state went from `from` to `to`: start the animation, unless something rules it out.
    fn changed(
        &mut self,
        now: Instant,
        from: SpaceId,
        to: SpaceId,
        mode: SpaceMotion,
        lookup: &dyn Lookup,
    ) {
        let hint = self.hint.take();
        // Carried on from a swipe's release: `commit` already set the run up.
        if self.run.is_some_and(
            |run| matches!(run.kind, Kind::Change { from: f, to: t, .. } if f == from && t == to),
        ) {
            return;
        }
        self.run = None;
        let (Some(a), Some(b)) = (lookup.position(from), lookup.position(to)) else {
            return;
        };
        let way = hint.unwrap_or(Way::between(a, b));
        let (mode, length) = match mode {
            SpaceMotion::None => return,
            SpaceMotion::Slide => (SpaceMotion::Slide, SLIDE),
            SpaceMotion::Fade => (SpaceMotion::Fade, FADE),
            // A change that did not come from a swipe slides: nothing is under the fingers.
            SpaceMotion::Follow => (SpaceMotion::Slide, SLIDE),
        };
        self.run = Some(Run {
            kind: Kind::Change { from, to, way },
            mode,
            start: now,
            length,
            x0: 0.,
        });
    }

    /// The pose while the fingers move the list: the list follows them, and the neighbour comes in
    /// on the side they are pulling from, one width away from it.
    fn dragging(&mut self, current: SpaceId, width: f32, lookup: &dyn Lookup) -> Option<Pose> {
        let live_x = self.drag.x() / width.max(1.);
        let way = Way::of_swipe(live_x);
        let space = lookup.neighbour(way)?;
        if space == current {
            return None;
        }
        Some(Pose {
            live_x,
            live_alpha: 1.,
            other: Some(Other {
                space,
                // `Prev` is on the left of the live layer (`sign` is -1), `Next` on the right.
                x: live_x + way.sign(),
                alpha: 1.,
            }),
            colour: Some(Blend {
                from: current,
                to: space,
                t: clamp01(live_x.abs()),
            }),
            wash: None,
            name: None,
        })
    }

    /// The fingers let go and the swipe goes on to `way`: the caller has asked for the change. The
    /// tabs carry on from where the fingers left them, `x` points from the middle.
    pub fn commit(
        &mut self,
        now: Instant,
        x: f32,
        width: f32,
        from: SpaceId,
        to: SpaceId,
        way: Way,
    ) {
        let x0 = (x / width.max(1.)).clamp(-1., 1.);
        let left = (-way.sign() - x0).abs();
        self.hint = None;
        // `seen` is moved on by the next frame's `changed`: it finds this run and keeps it.
        self.run = Some(Run {
            kind: Kind::Change { from, to, way },
            mode: SpaceMotion::Follow,
            start: now,
            length: settle_length(left),
            x0,
        });
    }

    /// The fingers let go short of the end: the list returns, and the neighbour with it.
    pub fn cancel(&mut self, now: Instant, x: f32, width: f32, neighbour: SpaceId) {
        let x0 = (x / width.max(1.)).clamp(-1., 1.);
        self.run = Some(Run {
            kind: Kind::Back { neighbour },
            mode: SpaceMotion::Follow,
            start: now,
            length: settle_length(x0.abs()),
            x0,
        });
    }
}

/// How long the rest of the way takes after the fingers let go, `left` of a width being left.
pub fn settle_length(left: f32) -> Duration {
    let left = clamp01(left);
    SETTLE_MIN + (SETTLE_MAX - SETTLE_MIN).mul_f32(left)
}

/// What the animation needs to know about the list of Spaces.
pub trait Lookup {
    /// Where the Space is in the list, `None` if it is gone.
    fn position(&self, space: SpaceId) -> Option<usize>;
    /// The Space a swipe by `way` goes to.
    fn neighbour(&self, way: Way) -> Option<SpaceId>;
}

/// The pose of an animation `p` of the way through, `now`.
fn pose_of(run: &Run, p: f32, _now: Instant) -> Pose {
    match run.kind {
        Kind::Back { neighbour } => {
            let live_x = run.x0 * (1. - out_cubic(p));
            let side = if run.x0 < 0. { 1. } else { -1. };
            Pose {
                live_x,
                live_alpha: 1.,
                other: Some(Other {
                    space: neighbour,
                    x: live_x + side,
                    alpha: 1.,
                }),
                colour: None,
                wash: None,
                name: None,
            }
        }
        Kind::Change { from, to, way } => {
            let s = way.sign();
            match run.mode {
                SpaceMotion::Fade => {
                    let e = in_out_cubic(p);
                    Pose {
                        live_x: 0.,
                        live_alpha: e,
                        other: Some(Other {
                            space: from,
                            x: 0.,
                            alpha: 1. - e,
                        }),
                        colour: Some(Blend { from, to, t: e }),
                        wash: Some(Wash {
                            side: s,
                            radius: out_cubic(p) * 1.5,
                            alpha: 0.32 * (1. - p).powi(2) * (p * 6.).min(1.),
                        }),
                        name: Some(NameChange {
                            from,
                            t: out_cubic(p),
                            way,
                            roll: true,
                        }),
                    }
                }
                _ => {
                    // The old tabs travel from `x0` to a width away on the side they leave to; the
                    // new ones are one width behind them, on the side they come from.
                    let out_x = run.x0 + (-s - run.x0) * out_cubic(p);
                    let live_x = out_x + s;
                    Pose {
                        live_x,
                        live_alpha: 1.,
                        other: Some(Other {
                            space: from,
                            x: out_x,
                            alpha: 1.,
                        }),
                        colour: Some(Blend {
                            from,
                            to,
                            t: clamp01(1. - live_x.abs()),
                        }),
                        wash: None,
                        name: Some(NameChange {
                            from,
                            t: clamp01(1. - live_x.abs()),
                            way,
                            roll: false,
                        }),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const W: f32 = 200.;

    /// Three Spaces, ids 1 to 3, in that order; the swipe wraps round.
    struct Three {
        at: u64,
    }

    impl Lookup for Three {
        fn position(&self, space: SpaceId) -> Option<usize> {
            (1..=3)
                .contains(&space.get())
                .then(|| usize::try_from(space.get() - 1).unwrap_or(0))
        }

        fn neighbour(&self, way: Way) -> Option<SpaceId> {
            let at = self.at - 1;
            let to = match way {
                Way::Next => (at + 1) % 3,
                Way::Prev => (at + 2) % 3,
            };
            Some(SpaceId::from_raw(to + 1))
        }
    }

    fn id(n: u64) -> SpaceId {
        SpaceId::from_raw(n)
    }

    fn after(t0: Instant, ms: u64) -> Instant {
        t0 + Duration::from_millis(ms)
    }

    fn near(a: f32, b: f32) -> bool {
        (a - b).abs() < 1e-4
    }

    #[test]
    fn the_way_is_the_order_of_the_list_or_the_side_the_fingers_went() {
        assert_eq!(Way::between(0, 1), Way::Next);
        assert_eq!(Way::between(2, 0), Way::Prev);
        assert_eq!(Way::Next.sign(), 1.);
        assert_eq!(Way::Prev.sign(), -1.);
        // The content follows the fingers: right is the Space before, as `Swipe` has it.
        assert_eq!(Way::of_swipe(40.), Way::Prev);
        assert_eq!(Way::of_swipe(-40.), Way::Next);
    }

    #[test]
    fn the_easings_start_and_end_where_they_should() {
        for f in [out_cubic, in_out_cubic] {
            assert!(near(f(0.), 0.) && near(f(1.), 1.));
            assert!(near(f(-3.), 0.) && near(f(9.), 1.), "clamped");
        }
        assert!(out_cubic(0.3) > 0.3, "out is quick at first");
        assert!(in_out_cubic(0.25) < 0.25 && in_out_cubic(0.75) > 0.75);
        assert!(near(in_out_cubic(0.5), 0.5));
    }

    #[test]
    fn nothing_plays_with_no_change_or_no_motion() {
        let now = Instant::now();
        let mut m = Motion::default();
        let sp = Three { at: 1 };
        // The first frame has nothing to compare with.
        assert_eq!(m.frame(now, id(1), SpaceMotion::Slide, W, &sp), None);
        assert_eq!(
            m.frame(after(now, 16), id(1), SpaceMotion::Slide, W, &sp),
            None
        );
        assert!(!m.is_busy());
        // A change with the motion off (or reduced motion, which the window passes as off).
        assert_eq!(
            m.frame(after(now, 32), id(2), SpaceMotion::None, W, &sp),
            None
        );
        assert!(!m.is_busy());
        // The flag off passes `None` too, and a hint left over from then does not decide the next
        // change: 3 to 1 is `Prev` by the list, and the stale `Next` is gone.
        m.hint(Way::Next);
        assert_eq!(
            m.frame(after(now, 48), id(3), SpaceMotion::None, W, &sp),
            None
        );
        let pose = m
            .frame(after(now, 64), id(1), SpaceMotion::Slide, W, &sp)
            .unwrap();
        assert!(pose.live_x < -0.9, "{}", pose.live_x);
    }

    #[test]
    fn slide_brings_the_new_tabs_in_from_the_side_the_person_went() {
        let t0 = Instant::now();
        let sp = Three { at: 2 };
        let mut m = Motion::default();
        m.frame(t0, id(1), SpaceMotion::Slide, W, &sp);
        // Personal (1) to Work (2): Next. The old tabs leave to the left, the new come from the right.
        let first = m
            .frame(after(t0, 1), id(2), SpaceMotion::Slide, W, &sp)
            .unwrap();
        let other = first.other.unwrap();
        assert_eq!(other.space, id(1));
        assert!(other.x <= 0. && other.x > -0.1, "just leaving: {}", other.x);
        assert!(near(first.live_x - other.x, 1.), "one width apart");
        assert!(first.live_x > 0.9);
        assert!(m.is_busy());
        // Halfway the new tabs are most of the way in; they are always one width behind the old.
        let mid = m
            .frame(after(t0, 1 + 130), id(2), SpaceMotion::Slide, W, &sp)
            .unwrap();
        assert!(mid.live_x < 0.3 && mid.live_x > 0., "{}", mid.live_x);
        assert!(near(mid.live_x - mid.other.unwrap().x, 1.));
        let blend = mid.colour.unwrap();
        assert_eq!((blend.from, blend.to), (id(1), id(2)));
        assert!(blend.t > 0.7, "the colour follows the tabs: {}", blend.t);
        // At the end the plain sidebar is back.
        assert_eq!(
            m.frame(after(t0, 400), id(2), SpaceMotion::Slide, W, &sp),
            None
        );
        assert!(!m.is_busy());
    }

    #[test]
    fn going_to_the_space_before_slides_the_other_way() {
        let t0 = Instant::now();
        let sp = Three { at: 1 };
        let mut m = Motion::default();
        m.frame(t0, id(2), SpaceMotion::Slide, W, &sp);
        let pose = m
            .frame(after(t0, 1), id(1), SpaceMotion::Slide, W, &sp)
            .unwrap();
        assert!(pose.live_x < -0.9, "the new tabs come from the left");
        assert!(pose.other.unwrap().x >= 0.);
    }

    #[test]
    fn a_swipe_that_wraps_round_slides_the_way_the_fingers_went() {
        // From the last Space to the first by "next": the list order says Prev, the swipe says Next.
        let t0 = Instant::now();
        let sp = Three { at: 1 };
        let mut m = Motion::default();
        m.frame(t0, id(3), SpaceMotion::Slide, W, &sp);
        m.hint(Way::Next);
        let pose = m
            .frame(after(t0, 1), id(1), SpaceMotion::Slide, W, &sp)
            .unwrap();
        assert!(
            pose.live_x > 0.9,
            "new tabs come from the right: {}",
            pose.live_x
        );
    }

    #[test]
    fn a_space_that_was_deleted_does_not_animate() {
        let t0 = Instant::now();
        let sp = Three { at: 1 };
        let mut m = Motion::default();
        m.frame(t0, id(9), SpaceMotion::Slide, W, &sp);
        assert_eq!(
            m.frame(after(t0, 1), id(1), SpaceMotion::Slide, W, &sp),
            None
        );
    }

    #[test]
    fn fade_cross_fades_in_place_with_a_wash_and_a_rolling_name() {
        let t0 = Instant::now();
        let sp = Three { at: 2 };
        let mut m = Motion::default();
        m.frame(t0, id(1), SpaceMotion::Fade, W, &sp);
        let start = m
            .frame(after(t0, 1), id(2), SpaceMotion::Fade, W, &sp)
            .unwrap();
        assert_eq!((start.live_x, start.other.unwrap().x), (0., 0.));
        assert!(start.live_alpha < 0.05 && start.other.unwrap().alpha > 0.95);
        let mid = m
            .frame(after(t0, 1 + 210), id(2), SpaceMotion::Fade, W, &sp)
            .unwrap();
        assert!(
            near(mid.live_alpha + mid.other.unwrap().alpha, 1.),
            "a cross-fade"
        );
        let wash = mid.wash.unwrap();
        assert_eq!(
            wash.side, 1.,
            "from the side the person went (Next: the right)"
        );
        assert!(wash.radius > 0. && wash.alpha > 0.);
        let name = mid.name.unwrap();
        assert!(name.roll && name.t > 0. && name.t < 1.);
        assert_eq!(
            m.frame(after(t0, 600), id(2), SpaceMotion::Fade, W, &sp),
            None
        );
    }

    #[test]
    fn follow_slides_a_change_that_came_from_somewhere_else() {
        // A dot, a key or a menu: nothing is under the fingers, so there is nothing to follow.
        let t0 = Instant::now();
        let sp = Three { at: 3 };
        let mut m = Motion::default();
        m.frame(t0, id(1), SpaceMotion::Follow, W, &sp);
        let pose = m
            .frame(after(t0, 1), id(3), SpaceMotion::Follow, W, &sp)
            .unwrap();
        assert!(pose.other.is_some() && pose.wash.is_none());
    }

    /// Where a release went (`Some(None)` is a spring back), or `None` when it was no release.
    fn released(fed: Option<&Fed>) -> Option<Option<Way>> {
        match fed {
            Some(Fed::Released { to, .. }) => Some(*to),
            _ => None,
        }
    }

    fn sideways(
        d: &mut Drag,
        t0: Instant,
        steps: &[(u64, f32, f32)],
        end_at: Option<u64>,
    ) -> Vec<Fed> {
        let mut out = Vec::new();
        for (i, (ms, dx, dy)) in steps.iter().enumerate() {
            let phase = if i == 0 { Phase::Started } else { Phase::Moved };
            out.push(d.feed(after(t0, *ms), (*dx, *dy), phase, true, W));
        }
        if let Some(ms) = end_at {
            out.push(d.feed(after(t0, ms), (0., 0.), Phase::Ended, true, W));
        }
        out
    }

    #[test]
    fn the_list_follows_the_fingers_and_a_vertical_scroll_is_left_alone() {
        let t0 = Instant::now();
        let mut d = Drag::default();
        // Mostly sideways: after a few points the swipe is the list's mover.
        let fed = sideways(
            &mut d,
            t0,
            &[(0, 4., 0.), (8, 10., 1.), (16, 20., 1.)],
            None,
        );
        assert_eq!(fed, [Fed::Ignored, Fed::Moved, Fed::Moved]);
        assert!(d.is_moving());
        assert!(near(d.x(), 34.), "{}", d.x());
        // Mostly vertical: it is the list's own scroll, and stays so for the rest of the gesture,
        // even when the fingers drift sideways.
        let mut v = Drag::default();
        let fed = sideways(
            &mut v,
            t0,
            &[(0, 1., 8.), (8, 30., 2.), (16, 30., 2.)],
            Some(24),
        );
        assert_eq!(fed, [Fed::Ignored; 4]);
        assert!(!v.is_moving() && v.x() == 0.);
    }

    #[test]
    fn the_list_never_goes_more_than_a_width_from_the_middle() {
        let t0 = Instant::now();
        let mut d = Drag::default();
        sideways(
            &mut d,
            t0,
            &[(0, 50., 0.), (10, 200., 0.), (20, 200., 0.)],
            None,
        );
        assert_eq!(d.x(), W);
        d.feed(after(t0, 30), (-900., 0.), Phase::Moved, true, W);
        assert_eq!(d.x(), -W);
    }

    #[test]
    fn letting_go_past_a_third_goes_on_and_short_of_it_springs_back() {
        let t0 = Instant::now();
        // Slowly, to 0.4 of the width to the left: Next.
        let mut d = Drag::default();
        let fed = sideways(
            &mut d,
            t0,
            &[(0, -20., 0.), (200, -30., 0.), (400, -30., 0.)],
            Some(900),
        );
        assert_eq!(released(fed.last()), Some(Some(Way::Next)));
        // Slowly, to the right, only a fifth of the width: back.
        let mut d = Drag::default();
        let fed = sideways(
            &mut d,
            t0,
            &[(0, 10., 0.), (400, 15., 0.), (800, 15., 0.)],
            Some(1_400),
        );
        assert_eq!(released(fed.last()), Some(None));
        // A swipe to the right past a third is the Space before.
        let mut d = Drag::default();
        let fed = sideways(&mut d, t0, &[(0, 40., 0.), (300, 40., 0.)], Some(900));
        assert_eq!(released(fed.last()), Some(Some(Way::Prev)));
    }

    #[test]
    fn a_short_quick_flick_goes_on_and_a_flick_against_the_swipe_does_not() {
        let t0 = Instant::now();
        // 30 points in 30 ms: 1000 points a second, well short of a third of the width.
        let mut d = Drag::default();
        let fed = sideways(
            &mut d,
            t0,
            &[(0, -10., 0.), (15, -10., 0.), (30, -10., 0.)],
            Some(40),
        );
        assert_eq!(released(fed.last()), Some(Some(Way::Next)));
        // Fast back toward the middle after going 60 points the other way: the speed is against
        // the way it went, so it does not count, and 60 of 200 is short of a third.
        let mut d = Drag::default();
        let fed = sideways(
            &mut d,
            t0,
            &[
                (0, -50., 0.),
                (500, -30., 0.),
                (510, 10., 0.),
                (520, 10., 0.),
            ],
            Some(530),
        );
        assert_eq!(released(fed.last()), Some(None));
        assert!(goes_on(-24., -500., W) && !goes_on(-23., -900., W) && !goes_on(-24., -499., W));
    }

    #[test]
    fn a_gesture_the_system_took_back_never_goes_on() {
        let t0 = Instant::now();
        let mut d = Drag::default();
        sideways(&mut d, t0, &[(0, -60., 0.), (10, -60., 0.)], None);
        let fed = d.feed(after(t0, 20), (0., 0.), Phase::Cancelled, true, W);
        assert_eq!(released(Some(&fed)), Some(None));
        assert!(!d.is_moving());
    }

    #[test]
    fn a_trackpads_momentum_after_the_fingers_lift_is_not_a_new_swipe() {
        let t0 = Instant::now();
        let mut d = Drag::default();
        sideways(&mut d, t0, &[(0, -50., 0.), (10, -50., 0.)], Some(20));
        // Momentum events keep coming, as moves, every few milliseconds.
        for ms in [30, 46, 62, 78, 94] {
            let fed = d.feed(after(t0, ms), (-20., 0.), Phase::Moved, true, W);
            assert_eq!(fed, Fed::Ignored, "{ms}");
        }
        assert!(!d.is_moving());
        // A new touch is a new swipe: 20 points sideways tell it from a scroll at once.
        let fed = d.feed(after(t0, 400), (-20., 0.), Phase::Started, true, W);
        assert_eq!(fed, Fed::Moved);
        assert!(d.is_moving() && near(d.x(), -20.));
    }

    #[test]
    fn a_wheel_is_let_go_after_a_pause_and_a_trackpad_only_after_a_long_one() {
        let t0 = Instant::now();
        // A wheel (not precise): two quick notches of 30 points make a flick, then quiet.
        let mut wheel = Drag::default();
        wheel.feed(t0, (-30., 0.), Phase::Moved, false, W);
        wheel.feed(after(t0, 20), (-30., 0.), Phase::Moved, false, W);
        assert!(wheel.is_moving());
        assert_eq!(wheel.poll(after(t0, 80)), None, "not yet");
        assert_eq!(
            released(wheel.poll(after(t0, 20 + 130)).as_ref()),
            Some(Some(Way::Next))
        );
        // Two slow notches (100 ms apart) are 60 points of 200 at 300 points a second: short of a
        // third and no flick, so the list goes back.
        let mut slow = Drag::default();
        slow.feed(t0, (-30., 0.), Phase::Moved, false, W);
        slow.feed(after(t0, 100), (-30., 0.), Phase::Moved, false, W);
        assert_eq!(
            released(slow.poll(after(t0, 100 + 130)).as_ref()),
            Some(None)
        );
        // A trackpad with the fingers resting says nothing and has not let go.
        let mut pad = Drag::default();
        sideways(&mut pad, t0, &[(0, -40., 0.), (10, -40., 0.)], None);
        assert_eq!(pad.poll(after(t0, 400)), None);
        assert!(pad.is_moving());
        assert!(matches!(
            pad.poll(after(t0, 1_000)),
            Some(Fed::Released { .. })
        ));
    }

    #[test]
    fn the_neighbour_comes_in_on_the_side_the_fingers_pull_from() {
        let t0 = Instant::now();
        let sp = Three { at: 2 };
        let mut m = Motion::default();
        m.frame(t0, id(2), SpaceMotion::Follow, W, &sp);
        // 60 points to the left: the live list is at -0.3 and Next (3) is one width to its right.
        m.drag
            .feed(after(t0, 1), (-60., 0.), Phase::Started, true, W);
        m.drag.feed(after(t0, 9), (0., 0.), Phase::Moved, true, W);
        let pose = m
            .frame(after(t0, 10), id(2), SpaceMotion::Follow, W, &sp)
            .unwrap();
        assert!(near(pose.live_x, -0.3), "{}", pose.live_x);
        let other = pose.other.unwrap();
        assert_eq!(other.space, id(3));
        assert!(near(other.x, 0.7));
        let blend = pose.colour.unwrap();
        assert_eq!((blend.from, blend.to), (id(2), id(3)));
        assert!(near(blend.t, 0.3));
        assert!(m.is_busy());
        // And to the right it is Prev (1), on the left.
        let mut m = Motion::default();
        m.frame(t0, id(2), SpaceMotion::Follow, W, &sp);
        m.drag
            .feed(after(t0, 1), (80., 0.), Phase::Started, true, W);
        m.drag.feed(after(t0, 9), (0., 0.), Phase::Moved, true, W);
        let pose = m
            .frame(after(t0, 10), id(2), SpaceMotion::Follow, W, &sp)
            .unwrap();
        assert!(near(pose.live_x, 0.4));
        let other = pose.other.unwrap();
        assert_eq!(other.space, id(1));
        assert!(near(other.x, -0.6));
    }

    #[test]
    fn a_swipe_that_goes_on_carries_from_where_the_fingers_left_it() {
        let t0 = Instant::now();
        let sp = Three { at: 3 };
        let mut m = Motion::default();
        m.frame(t0, id(2), SpaceMotion::Follow, W, &sp);
        // Let go at -80 points (-0.4), going Next from 2 to 3.
        m.commit(after(t0, 100), -80., W, id(2), id(3), Way::Next);
        let pose = m
            .frame(after(t0, 101), id(3), SpaceMotion::Follow, W, &sp)
            .unwrap();
        let old = pose.other.unwrap();
        assert_eq!(old.space, id(2));
        assert!(
            old.x < -0.39 && old.x > -0.5,
            "the old tabs carry on from -0.4: {}",
            old.x
        );
        assert!(
            pose.live_x > 0.5 && pose.live_x < 0.65,
            "the new ones from 0.6: {}",
            pose.live_x
        );
        assert!(near(pose.live_x - old.x, 1.));
        // It takes less time than a whole slide, because less is left.
        assert!(settle_length(0.6) < SLIDE);
        assert_eq!(
            m.frame(after(t0, 100 + 300), id(3), SpaceMotion::Follow, W, &sp),
            None
        );
    }

    #[test]
    fn a_swipe_that_goes_on_but_whose_change_is_refused_plays_nothing() {
        let t0 = Instant::now();
        let sp = Three { at: 2 };
        let mut m = Motion::default();
        m.frame(t0, id(2), SpaceMotion::Follow, W, &sp);
        m.commit(after(t0, 10), -80., W, id(2), id(3), Way::Next);
        // The state is still in 2: the run is dropped, not drawn.
        assert_eq!(
            m.frame(after(t0, 20), id(2), SpaceMotion::Follow, W, &sp),
            None
        );
        assert!(!m.is_busy());
    }

    #[test]
    fn a_swipe_that_springs_back_returns_the_list_and_its_neighbour() {
        let t0 = Instant::now();
        let sp = Three { at: 2 };
        let mut m = Motion::default();
        m.frame(t0, id(2), SpaceMotion::Follow, W, &sp);
        m.cancel(after(t0, 100), -40., W, id(3));
        let pose = m
            .frame(after(t0, 101), id(2), SpaceMotion::Follow, W, &sp)
            .unwrap();
        assert!(pose.live_x < 0. && pose.live_x > -0.21, "{}", pose.live_x);
        let other = pose.other.unwrap();
        assert_eq!(other.space, id(3));
        assert!(near(other.x - pose.live_x, 1.), "still one width apart");
        assert!(pose.colour.is_none() && pose.wash.is_none());
        let late = m
            .frame(after(t0, 100 + 80), id(2), SpaceMotion::Follow, W, &sp)
            .unwrap();
        assert!(late.live_x.abs() < pose.live_x.abs(), "on its way back");
        assert_eq!(
            m.frame(after(t0, 100 + 400), id(2), SpaceMotion::Follow, W, &sp),
            None
        );
        // To the right it is the Space before, on the left.
        let mut m = Motion::default();
        m.frame(t0, id(2), SpaceMotion::Follow, W, &sp);
        m.cancel(after(t0, 100), 40., W, id(1));
        let pose = m
            .frame(after(t0, 101), id(2), SpaceMotion::Follow, W, &sp)
            .unwrap();
        assert!(near(pose.other.unwrap().x - pose.live_x, -1.));
    }

    #[test]
    fn turning_the_motion_off_in_the_middle_stops_everything() {
        let t0 = Instant::now();
        let sp = Three { at: 2 };
        let mut m = Motion::default();
        m.frame(t0, id(1), SpaceMotion::Slide, W, &sp);
        assert!(
            m.frame(after(t0, 1), id(2), SpaceMotion::Slide, W, &sp)
                .is_some()
        );
        assert_eq!(
            m.frame(after(t0, 5), id(2), SpaceMotion::None, W, &sp),
            None
        );
        assert!(!m.is_busy());
        m.drag
            .feed(after(t0, 6), (-60., 0.), Phase::Started, true, W);
        m.drag.feed(after(t0, 7), (-1., 0.), Phase::Moved, true, W);
        assert_eq!(
            m.frame(after(t0, 8), id(2), SpaceMotion::None, W, &sp),
            None
        );
        assert!(!m.drag.is_moving(), "the swipe is dropped with the motion");
    }

    #[test]
    fn the_module_has_no_gpui_in_it() {
        let source = include_str!("space_motion.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let uses: Vec<&str> = production
            .lines()
            .filter(|l| l.trim_start().starts_with("use "))
            .collect();
        assert!(uses.iter().all(|l| !l.contains("gpui")), "{uses:?}");
    }
}
