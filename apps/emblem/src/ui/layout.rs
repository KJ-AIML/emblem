//! Where the window's parts go: the sidebar, the page's card and the room for the traffic lights.
//!
//! Pure arithmetic on plain `f32` rects (no GPUI types), so every size rule is a unit test and the
//! window can hand AppKit nothing negative, NaN or empty (R5): every input is clamped first, a
//! window that cannot hold a card still gets a 1×1 one, and `plan` has no failure to report.
//!
//! The rules (all lengths in points, the window's top-left is the origin):
//! - **Left** (`left`): the sidebar fills the left edge, full height, `sidebar_w` wide (clamped to
//!   `SIDEBAR_MIN..=SIDEBAR_MAX`). The card is the page: it starts where the sidebar ends and keeps
//!   `CARD_GAP` of the frame around it on the top, right and bottom (none on the sidebar side),
//!   with `CARD_RADIUS` corners. The sidebar's first `TRAFFIC_ROW_H` points hold the window's
//!   traffic lights (`traffic_room`).
//! - **The card keeps at least `MIN_CARD_W`.** The sidebar gives way first (down to `SIDEBAR_MIN`);
//!   when even that leaves the card narrower, the sidebar is **squeezed out** for that frame
//!   (`Plan::squeezed`). The window's minimum size (`WINDOW_MIN_W`) makes that impossible in
//!   practice; the rule stays as the defensive path.
//! - **Folded by the person** (`folded`): no sidebar; the card has the frame on all four sides,
//!   and no traffic-light room: the window hides the buttons while the person has the sidebar away.
//! - **Squeezed out** is not folded: the sidebar is missing but the person did not fold it, so the
//!   lights stay visible and keep their room (`traffic_room` is `Some`), which the toolbar gives
//!   them and makes a drag area. A later change of `folded` is the person's: ⌘S or a peek must
//!   still be able to act on a window that is wide again.
//! - **The lights are visible exactly when `traffic_room` is `Some`:** not in full screen, and not
//!   while folded by the person. The integration hides them (`set_traffic_lights_hidden`) when it
//!   is `None` and `folded` (never because the sidebar is `None` alone, and never on `squeezed`),
//!   and calls it again whenever the plan says "hidden" (AppKit may show them again after a
//!   full-screen round trip). With a sidebar the room is the first row of the sidebar
//!   (`traffic_room`'s height, so none in full screen: an open sidebar there has no empty band);
//!   without one, the first `TRAFFIC_ROOM_W` points of the toolbar (Left) or of the strip (Top).
//! - **Top** (`!left`): no sidebar and no card; the page is not framed, so `radius` is 0. The strip
//!   across the top reserves `TRAFFIC_ROOM_W` for the lights; `card` is the whole window (the
//!   window lays the strip, the toolbar and the page out itself).
//! - **Full screen**: macOS takes the traffic lights away, so no room is kept for them, and the
//!   page goes edge to edge: no gap and no rounded corners, as with a video filling the screen
//!   (Search #607). The sidebar, if it is open, stays beside the page: the tabs and the field live
//!   in it.

use emblem_blueprint::{SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};

/// `n` points as an `f32`, for a constant: `as` is not allowed in this code base and `f32::from`
/// is not `const`, so it counts. The sidebar's limits are the blueprint's (one source) and are a
/// few hundred, so the count is short and done at compile time.
const fn points(n: u32) -> f32 {
    let (mut points, mut i) = (0., 0);
    while i < n {
        points += 1.;
        i += 1;
    }
    points
}

/// The sidebar's width when nothing else says (`Settings::sidebar_width`'s default).
pub const SIDEBAR_W: f32 = points(SIDEBAR_WIDTH_DEFAULT);
/// The narrowest and the widest the sidebar may be (the blueprint's limits of `sidebar_width`).
pub const SIDEBAR_MIN: f32 = points(SIDEBAR_WIDTH_MIN);
pub const SIDEBAR_MAX: f32 = points(SIDEBAR_WIDTH_MAX);
/// The corner radius of the page's card.
pub const CARD_RADIUS: f32 = 10.;
/// The frame left visible around the card (top, right, bottom; the sidebar side has none).
pub const CARD_GAP: f32 = 6.;
/// The height of the row at the top of the sidebar, where the traffic lights are.
pub const TRAFFIC_ROW_H: f32 = 38.;
/// The width the traffic lights take, from the window's left edge.
pub const TRAFFIC_ROOM_W: f32 = 78.;
/// The card is never narrower than this: the sidebar shrinks, then folds, to keep it.
pub const MIN_CARD_W: f32 = 320.;
/// The window's content minimum (`window::open`): the narrowest sidebar, the gap and the narrowest
/// card fit in it, so a sidebar the person has not folded is never squeezed out.
pub const WINDOW_MIN_W: f32 = 520.;
pub const WINDOW_MIN_H: f32 = 360.;
// The minimum holds the narrowest sidebar, the gap and the narrowest card, and not much more (a
// minimum that kept a wider card than needed would only take room from the person); the toolbar's
// lights' room, three buttons and a usable field fit in it too.
const _: () = assert!(WINDOW_MIN_W >= SIDEBAR_MIN + CARD_GAP + MIN_CARD_W);
const _: () = assert!(WINDOW_MIN_W < SIDEBAR_MIN + CARD_GAP + MIN_CARD_W + 20.);
const _: () = assert!(WINDOW_MIN_W >= TRAFFIC_ROOM_W + 3. * 30. + 200.);

/// What the window looks like now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Input {
    /// The window's size (width, height).
    pub window: (f32, f32),
    /// Tabs on the left (the sidebar), not across the top.
    pub left: bool,
    /// The sidebar is folded away (`Left` only).
    pub folded: bool,
    pub full_screen: bool,
    /// The width the sidebar asks for; `plan` clamps it.
    pub sidebar_w: f32,
}

/// A rectangle in window points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// Where everything goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    /// The sidebar, or `None` (top mode, folded, or too narrow a window for it).
    pub sidebar: Option<Rect>,
    /// The page's card (see the module docs for top mode).
    pub card: Rect,
    /// The room the traffic lights take at the window's top-left, or `None` where there are none
    /// to make room for (full screen) or they are hidden (the sidebar is away).
    pub traffic_room: Option<Rect>,
    /// The card's corner radius, 0 where the page is not a card.
    pub radius: f32,
    /// The sidebar is missing only because the window is too narrow for it (the person did not
    /// fold it).
    pub squeezed: bool,
}

/// What is left of the frame around the card, per side, in points. The window turns it into the
/// margins of the column the card sits in.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Gaps {
    /// Between the sidebar (or the window's edge) and the card.
    pub left: f32,
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
}

impl Plan {
    /// The gaps `self` leaves around its card in a window of `window` points: exact by
    /// construction, never negative.
    pub fn gaps(&self, window: (f32, f32)) -> Gaps {
        let (w, h) = (dimension(window.0), dimension(window.1));
        let sidebar_edge = self.sidebar.map_or(0., |s| s.x + s.w);
        Gaps {
            left: (self.card.x - sidebar_edge).max(0.),
            top: self.card.y.max(0.),
            right: (w - (self.card.x + self.card.w)).max(0.),
            bottom: (h - (self.card.y + self.card.h)).max(0.),
        }
    }
}

/// A window length as something AppKit can be handed: finite, at least 1 pt.
fn dimension(v: f32) -> f32 {
    if v.is_finite() { v.max(1.) } else { 1. }
}

/// The sidebar width asked for, kept in `SIDEBAR_MIN..=SIDEBAR_MAX` (the default when it is not a
/// number).
fn asked_sidebar(v: f32) -> f32 {
    if v.is_finite() {
        v.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
    } else {
        SIDEBAR_W
    }
}

/// Where everything goes (see the module docs). Pure, total and never negative.
pub fn plan(i: Input) -> Plan {
    let (w, h) = (dimension(i.window.0), dimension(i.window.1));
    // Full screen: the page reaches every edge; otherwise the frame shows around it.
    let gap = if i.full_screen { 0. } else { CARD_GAP };
    let radius = if i.left && !i.full_screen {
        CARD_RADIUS
    } else {
        0.
    };

    if !i.left {
        // The strip, the toolbar and the page are laid out by the window; the lights get their room
        // at the left of the strip.
        return Plan {
            sidebar: None,
            card: Rect { x: 0., y: 0., w, h },
            traffic_room: traffic_room(i.full_screen, w, h),
            radius,
            squeezed: false,
        };
    }

    // The widest sidebar that still leaves the card its minimum and the frame on the right. If
    // even the narrowest does not fit, the sidebar folds for this frame: squeezed out, which is
    // not the person's fold (the lights stay, and so does their room).
    let room = w - gap - MIN_CARD_W;
    let fits = room >= SIDEBAR_MIN;
    let sidebar_w = (!i.folded && fits).then(|| asked_sidebar(i.sidebar_w).min(room));
    let left_gap = if sidebar_w.is_some() { 0. } else { gap };
    let card_x = sidebar_w.unwrap_or(left_gap);
    let card_w = (w - card_x - gap).max(1.);
    let card_h = (h - 2. * gap).max(1.);
    Plan {
        sidebar: sidebar_w.map(|sw| Rect {
            x: 0.,
            y: 0.,
            w: sw,
            h,
        }),
        card: Rect {
            x: card_x,
            y: gap,
            w: card_w,
            h: card_h,
        },
        // The lights are hidden only while the person has the sidebar folded: then nothing is kept
        // for them. Otherwise they are visible (not in full screen), in the sidebar's row, or,
        // with the sidebar squeezed out, in the toolbar's.
        traffic_room: if i.folded {
            None
        } else {
            traffic_room(i.full_screen, w, h)
        },
        radius: radius.min(card_w.min(card_h) / 2.),
        squeezed: !i.folded && !fits,
    }
}

/// The room for the traffic lights, unless the window is in full screen (macOS takes them away).
fn traffic_room(full_screen: bool, w: f32, h: f32) -> Option<Rect> {
    (!full_screen).then(|| Rect {
        x: 0.,
        y: 0.,
        w: TRAFFIC_ROOM_W.min(w),
        h: TRAFFIC_ROW_H.min(h),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(w: f32, h: f32) -> Input {
        Input {
            window: (w, h),
            left: true,
            folded: false,
            full_screen: false,
            sidebar_w: SIDEBAR_W,
        }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    #[test]
    fn open_left_window() {
        let p = plan(input(1200., 800.));
        assert_eq!(p.sidebar, Some(rect(0., 0., 240., 800.)));
        assert_eq!(p.card.x, 240.);
        assert_eq!(p.card.y, 6.);
        // The frame is visible on the right and at the bottom.
        assert_eq!(1200. - (p.card.x + p.card.w), 6.);
        assert_eq!(800. - (p.card.y + p.card.h), 6.);
        assert_eq!(p.radius, 10.);
        // The lights sit in the sidebar's first row.
        assert_eq!(p.traffic_room, Some(rect(0., 0., 78., 38.)));
    }

    #[test]
    fn folded_card_fills() {
        let p = plan(Input {
            folded: true,
            ..input(1200., 800.)
        });
        assert_eq!(p.sidebar, None);
        assert_eq!(p.card, rect(6., 6., 1188., 788.));
        assert_eq!(p.radius, 10.);
        // The buttons are hidden while the sidebar is folded.
        assert_eq!(p.traffic_room, None);
    }

    #[test]
    fn top_mode_has_no_sidebar_and_no_radius() {
        let p = plan(Input {
            left: false,
            ..input(1200., 800.)
        });
        assert_eq!(p.sidebar, None);
        assert_eq!(p.radius, 0.);
        assert_eq!(p.card, rect(0., 0., 1200., 800.));
        // The strip across the top keeps the room for the lights.
        assert_eq!(p.traffic_room, Some(rect(0., 0., 78., 38.)));
        // A fold setting left over from the other mode changes nothing.
        let folded = plan(Input {
            left: false,
            folded: true,
            ..input(1200., 800.)
        });
        assert_eq!(folded, p);
    }

    #[test]
    fn narrow_window_shrinks_sidebar_first() {
        // 520 wide: the card keeps its 320 and the right gap, so the sidebar gives way to 194.
        let p = plan(input(520., 800.));
        let sidebar = p.sidebar.map(|s| s.w);
        assert_eq!(sidebar, Some(520. - CARD_GAP - MIN_CARD_W));
        assert!(p.card.w >= MIN_CARD_W, "{p:?}");
        assert!(sidebar.is_some_and(|w| (SIDEBAR_MIN..SIDEBAR_W).contains(&w)));
        // And the card always starts where the sidebar ends.
        assert_eq!(p.card.x, sidebar.unwrap_or(0.));
        // Wide enough for the whole sidebar: it keeps its width.
        let wide = plan(input(240. + CARD_GAP + MIN_CARD_W, 800.));
        assert_eq!(wide.sidebar.map(|s| s.w), Some(240.));
        assert_eq!(wide.card.w, MIN_CARD_W);
    }

    #[test]
    fn very_narrow_folds_for_the_frame() {
        // Even the narrowest sidebar leaves the card under 320 here.
        let p = plan(input(480., 800.));
        assert_eq!(p.sidebar, None);
        assert!(p.card.w >= MIN_CARD_W, "{p:?}");
        // The person did not fold it, so the lights are still there and keep their room.
        assert!(p.squeezed);
        assert_eq!(p.traffic_room, Some(rect(0., 0., 78., 38.)));
        // Just wide enough for the narrowest sidebar: it stays.
        let edge = plan(input(SIDEBAR_MIN + CARD_GAP + MIN_CARD_W, 800.));
        assert_eq!(edge.sidebar.map(|s| s.w), Some(SIDEBAR_MIN));
        assert_eq!(edge.card.w, MIN_CARD_W);
        let under = plan(input(SIDEBAR_MIN + CARD_GAP + MIN_CARD_W - 1., 800.));
        assert_eq!(under.sidebar, None);
    }

    /// M2: a sidebar folded by the person and one squeezed out by a narrow window are two states.
    /// The lights are hidden only for the first; the integration reads `squeezed` (or
    /// `traffic_room`) and never mistakes the second for the first.
    #[test]
    fn folded_by_the_person_is_not_squeezed_out() {
        // Narrow and folded by the person: not squeezed, the lights are hidden, no room.
        let folded_narrow = plan(Input {
            folded: true,
            ..input(480., 800.)
        });
        assert!(!folded_narrow.squeezed);
        assert_eq!(folded_narrow.sidebar, None);
        assert_eq!(folded_narrow.traffic_room, None);
        // Wide and folded: the same.
        let folded = plan(Input {
            folded: true,
            ..input(1200., 800.)
        });
        assert!(!folded.squeezed);
        assert_eq!(folded.traffic_room, None);
        // Open: not squeezed. Squeezed, lights visible, no sidebar, room for them.
        assert!(!plan(input(1200., 800.)).squeezed);
        let squeezed = plan(input(500., 800.));
        assert!(squeezed.squeezed && squeezed.sidebar.is_none());
        assert_eq!(squeezed.traffic_room, Some(rect(0., 0., 78., 38.)));
        // The edge: 506 holds the narrowest sidebar, 505 does not.
        assert!(!plan(input(506., 800.)).squeezed);
        assert!(plan(input(505., 800.)).squeezed);
        // Top mode has no sidebar to be squeezed out of.
        for w in [100., 480., 1200.] {
            let top = plan(Input {
                left: false,
                ..input(w, 800.)
            });
            assert!(!top.squeezed, "{w}");
        }
    }

    /// M2: wherever the lights are visible (not full screen, not folded by the person) and no
    /// sidebar holds them, the plan keeps their room: the toolbar or the strip gives it to them and
    /// makes it a drag area. Where they are hidden, or gone (full screen), there is none.
    #[test]
    fn the_lights_have_room_whenever_they_are_visible() {
        for w in (0..2000_u16).step_by(37).map(f32::from) {
            for left in [true, false] {
                for folded in [false, true] {
                    for full_screen in [false, true] {
                        let p = plan(Input {
                            left,
                            folded,
                            full_screen,
                            ..input(w, 600.)
                        });
                        let hidden_by_the_person = left && folded;
                        let visible = !full_screen && !hidden_by_the_person;
                        assert_eq!(
                            p.traffic_room.is_some(),
                            visible,
                            "{w} left {left} folded {folded} full {full_screen}: {p:?}"
                        );
                        // `squeezed` is what a missing sidebar is when the person did not fold.
                        assert_eq!(
                            p.squeezed,
                            left && !folded && p.sidebar.is_none(),
                            "{w} left {left} folded {folded} full {full_screen}: {p:?}"
                        );
                    }
                }
            }
        }
    }

    /// L5 and M2: at the window's minimum a sidebar that was not folded is never squeezed out and
    /// the card keeps `MIN_CARD_W`; the minimum is exactly what the rule needs, no more.
    #[test]
    fn the_window_minimum_never_squeezes() {
        for w in (500..2400_u16)
            .step_by(3)
            .map(f32::from)
            .filter(|w| *w >= WINDOW_MIN_W)
        {
            let p = plan(input(w, WINDOW_MIN_H));
            assert!(!p.squeezed && p.sidebar.is_some(), "{w}: {p:?}");
            assert!(p.card.w >= MIN_CARD_W, "{w}: {p:?}");
        }
    }

    /// L1: the traffic row at the top of the sidebar is `traffic_room`'s height where there is a
    /// sidebar, and nothing where the lights are not (full screen: an open sidebar keeps its tabs
    /// but not an empty band where the lights were). The window sizes the row from it.
    #[test]
    fn the_sidebar_row_is_only_there_for_the_lights() {
        let row_h = |p: &Plan| p.sidebar.and(p.traffic_room).map_or(0., |r| r.h);
        assert_eq!(row_h(&plan(input(1200., 800.))), TRAFFIC_ROW_H);
        let full = plan(Input {
            full_screen: true,
            ..input(1200., 800.)
        });
        assert!(full.sidebar.is_some());
        assert_eq!(row_h(&full), 0.);
        // No sidebar, no row (the room is then the toolbar's or the strip's).
        let folded = plan(Input {
            folded: true,
            ..input(1200., 800.)
        });
        assert_eq!(row_h(&folded), 0.);
        let squeezed = plan(input(480., 800.));
        assert_eq!(
            (row_h(&squeezed), squeezed.traffic_room.is_some()),
            (0., true)
        );
    }

    #[test]
    fn the_sidebar_asks_for_a_width_and_is_clamped() {
        for (asked, got) in [
            (100., SIDEBAR_MIN),
            (300., 300.),
            (900., SIDEBAR_MAX),
            (f32::NAN, SIDEBAR_W),
            (f32::INFINITY, SIDEBAR_W),
            (-5., SIDEBAR_MIN),
        ] {
            let p = plan(Input {
                sidebar_w: asked,
                ..input(1600., 900.)
            });
            assert_eq!(p.sidebar.map(|s| s.w), Some(got), "asked {asked}");
        }
    }

    #[test]
    fn full_screen_goes_edge_to_edge() {
        // Nothing to make room for and no frame: the card is the whole window.
        for (left, folded) in [(true, true), (false, false)] {
            let p = plan(Input {
                left,
                folded,
                full_screen: true,
                ..input(1200., 800.)
            });
            assert_eq!(p.card, rect(0., 0., 1200., 800.), "left {left}");
            assert_eq!(p.radius, 0.);
            assert_eq!(p.traffic_room, None);
            assert_eq!(p.sidebar, None);
        }
        // An open sidebar stays (the tabs and the field live in it); the page fills the rest.
        let p = plan(Input {
            full_screen: true,
            ..input(1200., 800.)
        });
        assert_eq!(p.sidebar, Some(rect(0., 0., 240., 800.)));
        assert_eq!(p.card, rect(240., 0., 960., 800.));
        assert_eq!(p.radius, 0.);
        assert_eq!(p.traffic_room, None);
        // Out of full screen the room and the frame come back, folded or not.
        let back = plan(input(1200., 800.));
        assert_eq!(back.traffic_room, Some(rect(0., 0., 78., 38.)));
        assert_eq!(back.radius, 10.);
    }

    /// One source for the sidebar's limits: the blueprint's, which the setting is read and the
    /// command clamps with.
    #[test]
    fn the_sidebars_limits_are_the_blueprints() {
        assert_eq!(SIDEBAR_W, 240.);
        assert_eq!(SIDEBAR_MIN, 180.);
        assert_eq!(SIDEBAR_MAX, 420.);
        assert_eq!(points(0), 0.);
        assert_eq!(points(SIDEBAR_WIDTH_MIN), f32::from(180_u16));
        assert_eq!(points(SIDEBAR_WIDTH_MAX), f32::from(420_u16));
        assert_eq!(points(SIDEBAR_WIDTH_DEFAULT), f32::from(240_u16));
    }

    /// The layout folds the sidebar for a frame by itself; the person's fold is another thing,
    /// which `plan` only reads (it has no way to write it).
    #[test]
    fn a_narrow_window_folds_the_frame_not_the_persons_fold() {
        let narrow = Input {
            folded: false,
            ..input(480., 800.)
        };
        assert_eq!(plan(narrow).sidebar, None);
        // The same input, a wider window again: the sidebar is back with no one having unfolded it.
        let wide = Input {
            window: (1200., 800.),
            ..narrow
        };
        assert!(plan(wide).sidebar.is_some());
    }

    #[test]
    fn the_gaps_are_what_the_card_leaves() {
        let open = plan(input(1200., 800.)).gaps((1200., 800.));
        assert_eq!(
            (open.left, open.top, open.right, open.bottom),
            (0., 6., 6., 6.)
        );
        let folded = plan(Input {
            folded: true,
            ..input(1200., 800.)
        })
        .gaps((1200., 800.));
        assert_eq!(
            (folded.left, folded.top, folded.right, folded.bottom),
            (6., 6., 6., 6.)
        );
        let full = plan(Input {
            full_screen: true,
            folded: true,
            ..input(1200., 800.)
        })
        .gaps((1200., 800.));
        assert_eq!(
            (full.left, full.top, full.right, full.bottom),
            (0., 0., 0., 0.)
        );
    }

    fn finite_and_sane(p: &Plan, what: &str) {
        let rects = [Some(p.card), p.sidebar, p.traffic_room];
        for r in rects.into_iter().flatten() {
            for v in [r.x, r.y, r.w, r.h] {
                assert!(v.is_finite(), "{what}: {p:?}");
            }
            assert!(r.x >= 0. && r.y >= 0., "{what}: {p:?}");
            assert!(r.w >= 1. && r.h >= 1., "{what}: {p:?}");
        }
        assert!(p.radius.is_finite() && p.radius >= 0., "{what}: {p:?}");
        if let Some(s) = p.sidebar {
            assert!(p.card.x >= s.x + s.w, "{what}: overlap {p:?}");
        }
    }

    #[test]
    fn never_negative_or_nan() {
        let odd = [f32::NAN, f32::INFINITY, f32::NEG_INFINITY, -50., 0., 0.5];
        let mut widths: Vec<f32> = (0..2000_u16).step_by(7).map(f32::from).collect();
        let mut heights: Vec<f32> = (0..1200_u16).step_by(11).map(f32::from).collect();
        widths.extend(odd);
        heights.extend(odd);
        for &w in &widths {
            for &h in &heights {
                for (left, folded, full_screen) in [
                    (true, false, false),
                    (true, true, false),
                    (false, false, false),
                    (true, false, true),
                    (true, true, true),
                    (false, false, true),
                ] {
                    for sidebar_w in [SIDEBAR_W, f32::NAN, -1., 1e9] {
                        let p = plan(Input {
                            window: (w, h),
                            left,
                            folded,
                            full_screen,
                            sidebar_w,
                        });
                        finite_and_sane(&p, &format!("{w}x{h} {left} {folded} {full_screen}"));
                        let g = p.gaps((w, h));
                        for v in [g.left, g.top, g.right, g.bottom] {
                            assert!(v.is_finite() && v >= 0., "{w}x{h}: {g:?}");
                        }
                    }
                }
            }
        }
        // A window that cannot hold a card still gets a 1×1 one, never an empty one.
        let p = plan(Input {
            folded: true,
            ..input(0., 0.)
        });
        assert_eq!((p.card.w, p.card.h), (1., 1.));
    }

    #[test]
    fn the_radius_never_exceeds_half_the_card() {
        let p = plan(Input {
            folded: true,
            ..input(14., 14.)
        });
        assert!(p.radius * 2. <= p.card.w.min(p.card.h), "{p:?}");
    }
}
