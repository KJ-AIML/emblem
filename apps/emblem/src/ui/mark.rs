//! The Peel mark inside the app: a round sticker, turned 45 degrees, its lower-right edge peeled up
//! to show its back (`docs/emblem/design/peel/mark.svg`, `mark-dark.svg`).
//!
//! It is one GPUI element (`mark`): two paths and two linear gradients, the points turned by hand
//! (one rotation), no blur and no picture. The body is the circle cut by a chord (an arc closed by
//! the chord); the flap is the chord closed by one quadratic curve that bows toward the middle, so
//! it lies inside the body by construction. On a light surface the sticker is cobalt with a light
//! flap; on a dark one it is paper (cream) with a cobalt flap, which keeps it clear of the dark
//! chrome (13.6:1).
//!
//! The geometry is the design's 1024-point box (`BOX`): the circle of radius 305 at the middle, the
//! settled chord at x = 672, the flap's control at `c - 1.7 (817 - c) lift`, the whole moved 12, 12
//! and turned 45 degrees about the middle. `peel` is the shape for any chord and lift: the Welcome
//! page's first screen animates it from uncut to settled once.

use gpui::{
    App, Background, Bounds, Hsla, IntoElement, PathBuilder, Pixels, Point, Window, canvas, fill,
    linear_color_stop, linear_gradient, point, prelude::*, px, rgba, size,
};

/// The design's box, in its own units.
pub const BOX: f32 = 1024.;
/// The circle's middle and radius, before the turn.
const MIDDLE: f32 = 512.;
const RADIUS: f32 = 305.;
/// Where an uncut circle's edge is: a chord there cuts nothing.
pub const EDGE: f32 = MIDDLE + RADIUS;
/// The settled chord.
pub const CHORD: f32 = 672.;
/// How far the flap folds back, per unit of the cut.
const FOLD: f32 = 1.7;
/// The shade under the flap is a wider curve, by this much.
const SHADE_WIDER: f32 = 1.22;
/// The move and the turn of the design's transform (`translate(12 12) rotate(45 512 512)`).
const SHIFT: f32 = 12.;
const TURN_COS: f32 = std::f32::consts::FRAC_1_SQRT_2;
const TURN_SIN: f32 = std::f32::consts::FRAC_1_SQRT_2;

/// The sticker cut at `chord` and folded by `lift`, in box units before the turn.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Peel {
    pub chord: f32,
    /// The chord's two ends, top and bottom (`y1 < y2`); both at the middle when uncut.
    pub y1: f32,
    pub y2: f32,
    /// The flap's control point (x; y is the middle).
    pub control: f32,
    /// The shade's control point.
    pub shade: f32,
    /// Is anything cut? An uncut sticker is the whole circle, with no flap.
    pub cut: bool,
}

/// The sticker for a chord at `chord` (`EDGE` uncut, `CHORD` settled) and a lift of 0 to 1.
pub fn peel(chord: f32, lift: f32) -> Peel {
    let chord = chord.clamp(CHORD.min(MIDDLE), EDGE);
    if chord >= EDGE - 0.5 {
        return Peel {
            chord: EDGE,
            y1: MIDDLE,
            y2: MIDDLE,
            control: EDGE,
            shade: EDGE,
            cut: false,
        };
    }
    let half = (RADIUS * RADIUS - (chord - MIDDLE) * (chord - MIDDLE))
        .max(0.)
        .sqrt();
    let fold = FOLD * (EDGE - chord) * lift;
    Peel {
        chord,
        y1: MIDDLE - half,
        y2: MIDDLE + half,
        control: chord - fold,
        shade: chord - fold * SHADE_WIDER,
        cut: true,
    }
}

/// `(x, y)` of the box as the design's transform puts it: turned 45 degrees about the middle, then
/// moved 12, 12.
pub fn turned(x: f32, y: f32) -> (f32, f32) {
    let (dx, dy) = (x - MIDDLE, y - MIDDLE);
    (
        MIDDLE + SHIFT + dx * TURN_COS - dy * TURN_SIN,
        MIDDLE + SHIFT + dx * TURN_SIN + dy * TURN_COS,
    )
}

/// Two colours of a linear gradient, from its start to its end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Stops {
    pub from: Hsla,
    pub to: Hsla,
}

impl Stops {
    pub fn new(from: Hsla, to: Hsla) -> Stops {
        Stops { from, to }
    }

    /// Both stops at `alpha` of their own alpha (`Hsla::opacity` already multiplies by it).
    fn faded(self, alpha: f32) -> Stops {
        Stops {
            from: self.from.opacity(alpha),
            to: self.to.opacity(alpha),
        }
    }
}

/// The colours of the mark: the sticker's body and its flap.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MarkColours {
    pub body: Stops,
    pub flap: Stops,
}

/// An opaque colour from `0xRRGGBB`.
pub fn hex(rgb: u32) -> Hsla {
    rgba((rgb << 8) | 0xff).into()
}

/// The paper of the sticker: its light and its shaded end.
pub const PAPER_HI: u32 = 0xfff8ea;
pub const PAPER_LO: u32 = 0xebddc2;

/// The mark's colours on a light (`dark == false`) or a dark surface (STYLE.md: `mark.svg`,
/// `mark-dark.svg`).
pub fn colours(dark: bool) -> MarkColours {
    if dark {
        MarkColours {
            body: Stops::new(hex(PAPER_HI), hex(PAPER_LO)),
            flap: Stops::new(hex(0x2647d8), hex(0x5b82ff)),
        }
    } else {
        MarkColours {
            body: Stops::new(hex(0x2f56f0), hex(0x1c33b8)),
            flap: Stops::new(hex(0x7c9bff), hex(0xc8d7ff)),
        }
    }
}

/// The direction of the body's gradient on screen: the design's top-left to bottom-right, turned
/// with the sticker, is straight down (CSS degrees, 0 is up).
const BODY_ANGLE: f32 = 180.;
/// The flap's: from the chord toward the fold, up and to the left once turned.
const FLAP_ANGLE: f32 = 315.;

/// Where the box is drawn: its top-left corner on the window and the size of one box unit.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Place {
    pub origin: Point<Pixels>,
    pub unit: f32,
}

impl Place {
    /// The whole box in `bounds`' top-left square.
    pub fn of(bounds: Bounds<Pixels>) -> Place {
        let side = f32::from(bounds.size.width).min(f32::from(bounds.size.height));
        Place {
            origin: bounds.origin,
            unit: side / BOX,
        }
    }

    /// A box point, turned, and moved and scaled by `lift`: `dy` box units down, `scale` about the
    /// middle (the first screen's drop).
    fn at(&self, x: f32, y: f32, lift: &Lift) -> Point<Pixels> {
        let (tx, ty) = turned(x, y);
        let sx = MIDDLE + (tx - MIDDLE) * lift.scale + lift.dx;
        let sy = MIDDLE + (ty - MIDDLE) * lift.scale + lift.dy;
        point(
            self.origin.x + px(sx * self.unit),
            self.origin.y + px(sy * self.unit),
        )
    }

    fn length(&self, l: f32, lift: &Lift) -> Pixels {
        px(l * lift.scale * self.unit)
    }
}

/// A move of the whole sticker, in box units (the first screen's drop; none for the mark).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Lift {
    pub dx: f32,
    pub dy: f32,
    pub scale: f32,
}

impl Lift {
    pub const NONE: Lift = Lift {
        dx: 0.,
        dy: 0.,
        scale: 1.,
    };
}

/// Paints the body of `p` (the circle cut by the chord) in `fill`.
pub fn paint_body(
    window: &mut Window,
    place: &Place,
    p: &Peel,
    lift: &Lift,
    fill: impl Into<Background>,
) {
    let r = place.length(RADIUS, lift);
    let mut path = PathBuilder::fill();
    if p.cut {
        path.move_to(place.at(p.chord, p.y1, lift));
        // The long way round, as the design's `A305,305 0 1 0`.
        path.arc_to(
            point(r, r),
            px(0.),
            true,
            false,
            place.at(p.chord, p.y2, lift),
        );
        path.close();
    } else {
        let left = place.at(MIDDLE - RADIUS, MIDDLE, lift);
        let right = place.at(MIDDLE + RADIUS, MIDDLE, lift);
        path.move_to(left);
        path.arc_to(point(r, r), px(0.), false, true, right);
        path.arc_to(point(r, r), px(0.), false, true, left);
        path.close();
    }
    if let Ok(path) = path.build() {
        window.paint_path(path, fill);
    }
}

/// Paints the region between the chord and a quadratic curve through `control` (the flap, or the
/// shade under it) in `fill`. Nothing for an uncut sticker.
pub fn paint_fold(
    window: &mut Window,
    place: &Place,
    p: &Peel,
    control: f32,
    lift: &Lift,
    fill: impl Into<Background>,
) {
    if !p.cut {
        return;
    }
    let mut path = PathBuilder::fill();
    path.move_to(place.at(p.chord, p.y1, lift));
    path.curve_to(
        place.at(p.chord, p.y2, lift),
        place.at(control, MIDDLE, lift),
    );
    path.close();
    if let Ok(path) = path.build() {
        window.paint_path(path, fill);
    }
}

/// A gradient of `stops` along `angle`.
pub fn gradient(angle: f32, stops: Stops) -> Background {
    linear_gradient(
        angle,
        linear_color_stop(stops.from, 0.),
        linear_color_stop(stops.to, 1.),
    )
}

/// Paints the settled mark in `bounds`, at `alpha`.
pub fn paint_mark(window: &mut Window, bounds: Bounds<Pixels>, colours: MarkColours, alpha: f32) {
    let place = Place::of(bounds);
    let p = peel(CHORD, 1.);
    paint_body(
        window,
        &place,
        &p,
        &Lift::NONE,
        gradient(BODY_ANGLE, colours.body.faded(alpha)),
    );
    paint_fold(
        window,
        &place,
        &p,
        p.control,
        &Lift::NONE,
        gradient(FLAP_ANGLE, colours.flap.faded(alpha)),
    );
}

/// The body's and the flap's gradient angles, for the first screen's sticker.
pub fn angles() -> (f32, f32) {
    (BODY_ANGLE, FLAP_ANGLE)
}

/// The mark, `size` points square, for a light or a dark surface.
pub fn mark(size: Pixels, dark: bool) -> impl IntoElement {
    mark_with(size, colours(dark))
}

/// The mark in other colours (the Welcome page's preview takes the chosen accent).
pub fn mark_with(size: Pixels, colours: MarkColours) -> impl IntoElement {
    canvas(
        |_, _: &mut Window, _: &mut App| {},
        move |bounds, (), window, _| paint_mark(window, bounds, colours, 1.),
    )
    .flex_none()
    .size(size)
}

/// The square of the box the sticker fills (the box has room for a shadow around it): the agent's
/// mark is drawn from this square, so it is as large as the icons beside it.
const TIGHT_FROM: f32 = MIDDLE - RADIUS;
const TIGHT: f32 = 2. * RADIUS + 2. * SHIFT;

/// The two eyes of the agent's mark, in box units, upright (not turned): left, top, width, height.
const EYES: [(f32, f32, f32, f32); 2] = [(359.2, 384.5, 63.4, 133.1), (498.6, 384.5, 63.4, 133.1)];

/// The agent's mark: the sticker with two eyes looking out of it, for an agent at work in Emblem
/// (`docs/emblem/design/agent-look/round-4-icons`, I12).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AgentColours {
    pub sticker: MarkColours,
    pub eyes: Hsla,
}

/// The agent mark's colours. The flap is lighter than the app's own mark's, so that it still reads
/// as a peeled corner at 16 points.
pub fn agent_colours(dark: bool) -> AgentColours {
    if dark {
        AgentColours {
            sticker: MarkColours {
                body: colours(true).body,
                flap: Stops::new(hex(0xb4c8ff), hex(0x5b82ff)),
            },
            eyes: hex(0x2647d8),
        }
    } else {
        AgentColours {
            sticker: MarkColours {
                body: colours(false).body,
                flap: Stops::new(hex(0xc8d7ff), hex(0x7c9bff)),
            },
            eyes: hex(PAPER_HI),
        }
    }
}

/// The agent's mark, `side` points square, for a light or a dark surface.
pub fn agent_mark(side: Pixels, dark: bool) -> impl IntoElement {
    let colours = agent_colours(dark);
    canvas(
        |_, _: &mut Window, _: &mut App| {},
        move |bounds, (), window, _| {
            let unit = f32::from(bounds.size.width) / TIGHT;
            let from = px(-TIGHT_FROM * unit);
            let origin = point(bounds.origin.x + from, bounds.origin.y + from);
            let whole = px(BOX * unit);
            paint_mark(
                window,
                Bounds::new(origin, size(whole, whole)),
                colours.sticker,
                1.,
            );
            for (x, y, w, h) in EYES {
                let eye = Bounds::new(
                    point(origin.x + px(x * unit), origin.y + px(y * unit)),
                    size(px(w * unit), px(h * unit)),
                );
                window.paint_quad(fill(eye, colours.eyes).corner_radii(px(w * unit / 2.)));
            }
        },
    )
    .flex_none()
    .size(side)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The eyes are on the paper: inside the circle, and clear of the peeled corner.
    #[test]
    fn the_agents_eyes_are_on_the_sticker_and_clear_of_the_flap() {
        let p = peel(CHORD, 1.);
        for (x, y, w, h) in EYES {
            for (cx, cy) in [(x, y), (x + w, y), (x, y + h), (x + w, y + h)] {
                let (dx, dy) = (cx - MIDDLE - SHIFT, cy - MIDDLE - SHIFT);
                assert!(dx.hypot(dy) < RADIUS - 20., "{cx}, {cy} is off the sticker");
                // Turned back, the flap's edge at this height is a point of its curve.
                let bx = MIDDLE + dx * TURN_COS + dy * TURN_SIN;
                let by = MIDDLE - dx * TURN_SIN + dy * TURN_COS;
                let t = (by - p.y1) / (p.y2 - p.y1);
                let edge = p.chord - 2. * t * (1. - t) * (p.chord - p.control);
                assert!(bx < edge, "{cx}, {cy} is under the flap");
            }
        }
    }

    #[test]
    fn the_agents_eyes_and_sticker_can_be_seen_in_both_themes() {
        use crate::ui::theme::measure::contrast;
        for (dark, ground) in [(true, 0x232326), (false, 0xffffff)] {
            let c = agent_colours(dark);
            for body in [c.sticker.body.from, c.sticker.body.to] {
                assert!(contrast(c.eyes, body) > 3., "eyes, dark {dark}");
                assert!(contrast(body, hex(ground)) > 3., "sticker, dark {dark}");
            }
        }
    }

    fn inside(x: f32, y: f32) -> bool {
        (0. ..=BOX).contains(&x) && (0. ..=BOX).contains(&y)
    }

    #[test]
    fn mark_paths_are_inside_their_box() {
        // The settled cut of `mark.svg`: the chord's ends at 252.3 and 771.7, the control at 425.5.
        let p = peel(CHORD, 1.);
        assert!(p.cut);
        assert!((p.y1 - 252.3).abs() < 0.1, "{}", p.y1);
        assert!((p.y2 - 771.7).abs() < 0.1, "{}", p.y2);
        assert!((p.control - 425.5).abs() < 0.01, "{}", p.control);
        // The whole circle, turned and moved, stays in the box: its middle at 524, 524.
        let (mx, my) = turned(MIDDLE, MIDDLE);
        assert!((mx - 524.).abs() < 0.01 && (my - 524.).abs() < 0.01);
        for (x, y) in [
            (mx - RADIUS, my),
            (mx + RADIUS, my),
            (mx, my - RADIUS),
            (mx, my + RADIUS),
        ] {
            assert!(inside(x, y), "{x}, {y}");
        }
        // Every point the paths name is in the box, and the flap's control is inside the circle,
        // so the flap lies on the body.
        for (x, y) in [
            (p.chord, p.y1),
            (p.chord, p.y2),
            (p.control, MIDDLE),
            (p.shade, MIDDLE),
        ] {
            let (tx, ty) = turned(x, y);
            assert!(inside(tx, ty), "{x}, {y} -> {tx}, {ty}");
        }
        assert!(p.control > MIDDLE - RADIUS && p.shade > MIDDLE - RADIUS);
        // The chord's ends are on the circle.
        let on_circle = |x: f32, y: f32| ((x - MIDDLE).hypot(y - MIDDLE) - RADIUS).abs() < 0.01;
        assert!(on_circle(p.chord, p.y1) && on_circle(p.chord, p.y2));
        // The turn puts the cut at the lower right: the chord's middle is right of and below the
        // sticker's middle.
        let (cx, cy) = turned(p.chord, MIDDLE);
        assert!(cx > mx && cy > my);
    }

    #[test]
    fn an_uncut_sticker_is_the_whole_circle_and_the_cut_grows_as_the_chord_moves_in() {
        let whole = peel(EDGE, 0.7);
        assert!(!whole.cut);
        assert_eq!(peel(EDGE + 50., 1.), whole);
        let half = peel((EDGE + CHORD) / 2., 0.85);
        assert!(half.cut);
        assert!(half.y2 - half.y1 < peel(CHORD, 1.).y2 - peel(CHORD, 1.).y1);
        // No lift: the flap is the chord itself.
        let flat = peel(CHORD, 0.);
        assert_eq!(flat.control, CHORD);
    }

    #[test]
    fn the_dark_mark_uses_paper_for_the_sticker() {
        let dark = colours(true);
        assert_eq!(dark.body, Stops::new(hex(0xfff8ea), hex(0xebddc2)));
        assert_eq!(dark.flap, Stops::new(hex(0x2647d8), hex(0x5b82ff)));
        let light = colours(false);
        assert_eq!(light.body, Stops::new(hex(0x2f56f0), hex(0x1c33b8)));
        assert_eq!(light.flap, Stops::new(hex(0x7c9bff), hex(0xc8d7ff)));
        // Paper on the dark chrome (`CHROME` #232326) is far above 3:1; cobalt would not be.
        let chrome = hex(0x232326);
        let paper = hex(0xf6eedd);
        assert!(crate::ui::theme::measure::contrast(paper, chrome) > 12.);
        assert!(crate::ui::theme::measure::contrast(hex(0x2647d8), chrome) < 3.);
    }

    #[test]
    fn the_new_tab_page_draws_the_mark_and_no_picture() {
        let newtab = include_str!("pages/newtab.rs");
        let code = &newtab[..newtab.find("#[cfg(test)]").unwrap_or(newtab.len())];
        assert!(!code.contains("include_bytes!"), "the PNG mark is back");
        assert!(code.contains("mark::mark("), "the new-tab page has no mark");
    }

    #[test]
    fn fading_a_stop_multiplies_its_alpha_once() {
        // A colour that is already half see-through, faded to half, is a quarter: not an eighth
        // (`Hsla::opacity` multiplies by itself).
        let half = gpui::hsla(0.6, 0.8, 0.5, 0.5);
        let opaque = gpui::hsla(0.1, 0.5, 0.9, 1.);
        let faded = Stops::new(half, opaque).faded(0.5);
        assert!((faded.from.a - 0.25).abs() < 1e-6, "{}", faded.from.a);
        assert!((faded.to.a - 0.5).abs() < 1e-6, "{}", faded.to.a);
        assert_eq!(
            (faded.from.h, faded.from.s, faded.from.l),
            (half.h, half.s, half.l)
        );
        // Not faded at all: unchanged.
        assert_eq!(Stops::new(half, opaque).faded(1.), Stops::new(half, opaque));
    }
}
