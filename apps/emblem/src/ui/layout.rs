//! Where the window's parts go: the sidebar, the page's card and the room for the traffic lights.
//!
//! Pure arithmetic on plain `f32` rects (no GPUI types), so every size rule is a unit test and the
//! window can hand AppKit nothing negative, NaN or empty (R5): every input is clamped first, a
//! window that cannot hold a card still gets a 1×1 one, and `plan` has no failure to report.
//!
//! The rules (all lengths in points, the window's top-left is the origin):
//! - **Left** (`left`): the sidebar fills the left edge, full height, `sidebar_w` wide (clamped to
//!   `SIDEBAR_MIN..=SIDEBAR_MAX`). The card starts where the sidebar ends and keeps `CARD_TOP_GAP`
//!   of the frame above it and `CARD_GAP` on the right and the bottom (none on the sidebar side),
//!   with `CARD_RADIUS` corners. The card holds the **toolbar** (P6: the sidebar toggle, back,
//!   forward, reload and the address pill, `TOOLBAR_H` high, a hairline under it) and under it
//!   the page (`Plan::page`): the toolbar is the card's top, so the page's top corners are square
//!   and only its bottom ones are rounded. The sidebar's first `TRAFFIC_ROW_H` points hold the
//!   window's traffic lights (`traffic_room`).
//! - **The card keeps at least `MIN_CARD_W`.** The sidebar gives way first (down to `SIDEBAR_MIN`);
//!   when even that leaves the card narrower, the sidebar is **squeezed out** for that frame
//!   (`Plan::squeezed`). The window's minimum size (`WINDOW_MIN_W`) makes that impossible in
//!   practice; the rule stays as the defensive path.
//! - **Folded by the person** (`folded`): no sidebar; the card has the frame on all four sides.
//!   The lights stay (P6: the toolbar is always there to hold them): their room is the first
//!   `TRAFFIC_ROOM_W` points of the window, which the toolbar leaves empty (`Plan::toolbar_inset`)
//!   and makes a drag area.
//! - **Squeezed out** is not folded: the sidebar is missing but the person did not fold it. It is
//!   laid out as a fold is (`squeezed` only tells the two apart: ⌘S or a peek must still be able to
//!   act on a window that is wide again).
//! - **The lights are visible exactly when `traffic_room` is `Some`:** not in full screen. With a
//!   sidebar the room is the first row of the sidebar (`traffic_room`'s height, so none in full
//!   screen: an open sidebar there has no empty band); without one, the first `TRAFFIC_ROOM_W`
//!   points of the toolbar (Left) or of the strip (Top).
//! - **Top** (`!left`): no sidebar and no card; the page is not framed, so `radius` is 0. The strip
//!   across the top reserves `TRAFFIC_ROOM_W` for the lights; `card` is the whole window (the
//!   window lays the strip, the toolbar and the page out itself).
//! - **Full screen**: macOS takes the traffic lights away, so no room is kept for them, and the
//!   page goes edge to edge: no gap and no rounded corners, as with a video filling the screen
//!   (Search #607). The sidebar, if it is open, stays beside the page: the tabs and the field live
//!   in it.

use emblem_blueprint::{SIDEBAR_WIDTH_DEFAULT, SIDEBAR_WIDTH_MAX, SIDEBAR_WIDTH_MIN};

use crate::ui::{split_view, toolbar, win_caption, win_menu};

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
/// The frame left visible around the card on its right and bottom (and on the left while the
/// sidebar is folded).
pub const CARD_GAP: f32 = 6.;
/// The frame left visible above the card. Less than `CARD_GAP`, so that the toolbar's content
/// (`CARD_TOP_GAP + (TOOLBAR_H - 1) / 2`, the hairline being the last point) is centred on the
/// traffic lights' centre, 19 pt down, as in the owner's reference. `[decided-by-agent]`.
pub const CARD_TOP_GAP: f32 = 3.;
/// The toolbar at the top of the card (P6): the sidebar toggle, back, forward, reload and the
/// address pill. The last point is the hairline under it.
pub const TOOLBAR_H: f32 = 33.;
/// The height of the row at the top of the sidebar, where the traffic lights are.
pub const TRAFFIC_ROW_H: f32 = 38.;
/// The width the traffic lights take, from the window's left edge.
pub const TRAFFIC_ROOM_W: f32 = 78.;
/// Height of the sidebar top row on Windows (App Menu header button, D-01).
pub const WIN_HEADER_ROW_H: f32 = win_menu::HEADER_ROW_H;
/// Leading width reserved in the folded Left toolbar on Windows for the compact Peel App Menu
/// button (D-04).
pub const WIN_COMPACT_LEADING_W: f32 = toolbar::BUTTON + toolbar::BUTTON_GAP;
/// Right reserve in the toolbar on Windows for Minimize / Maximize / Close caption buttons (D-02).
pub const WIN_CAPTION_RESERVE_W: f32 = win_caption::CAPTION_W;

/// Which operating system's window chrome [`plan_for`] lays out (D-01, D-02, D-04, B-05).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Chrome {
    /// macOS: native traffic lights at top-left (`78×38 pt`), no right-side caption buttons.
    Mac,
    /// Windows: sidebar App Menu header (`36 pt`), compact Peel button when folded (`34 pt`), and
    /// right-side caption buttons (`108 pt`).
    Windows,
}

impl Chrome {
    /// The window chrome for the running operating system.
    pub const fn current() -> Chrome {
        if cfg!(windows) {
            Chrome::Windows
        } else {
            Chrome::Mac
        }
    }
}
/// The card is never narrower than this: the sidebar shrinks, then folds, to keep it.
pub const MIN_CARD_W: f32 = 320.;
/// The window's content minimum (`window::open`): the narrowest sidebar, the gap and the narrowest
/// card fit in it, so a sidebar the person has not folded is never squeezed out.
pub const WINDOW_MIN_W: f32 = 520.;
pub const WINDOW_MIN_H: f32 = 360.;
// The minimum holds the narrowest sidebar, the gap and the narrowest card, and not much more (a
// minimum that kept a wider card than needed would only take room from the person); the toolbar
// fits in it too, with the pill at its least: in the narrowest card, and folded (the lights' room,
// the frame's gap beside the card, and the toolbar after the room). The toolbar's own constants,
// not numbers of their own (P6 review layout L6).
const _: () = assert!(WINDOW_MIN_W >= SIDEBAR_MIN + CARD_GAP + MIN_CARD_W);
const _: () = assert!(WINDOW_MIN_W < SIDEBAR_MIN + CARD_GAP + MIN_CARD_W + 20.);
const _: () = assert!(MIN_CARD_W >= toolbar::TOOLBAR_MIN_W);
const _: () = assert!(WINDOW_MIN_W >= TRAFFIC_ROOM_W + CARD_GAP + toolbar::TOOLBAR_MIN_W);
// The toolbar fits in the card with room for a page under it, even in the shortest window.
const _: () = assert!(WINDOW_MIN_H >= CARD_TOP_GAP + TOOLBAR_H + CARD_GAP + 100.);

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
    /// Split view (#28): the first page's share of the shared axis (in thousandths) and the axis,
    /// while a pair is on screen; `None` for one page. It fills `Plan::pages` (`split_view::panes`).
    pub split: Option<(u16, emblem_domain::tabs::SplitAxis)>,
}

/// A rectangle in window points.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

/// The rects the pages are placed in: one, or two side by side in a split (left first). A fixed
/// pair rather than a `Vec`, so `Plan` stays `Copy`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Pages {
    pub first: Rect,
    pub second: Option<Rect>,
}

impl Pages {
    /// One page in `rect`.
    pub fn one(rect: Rect) -> Pages {
        Pages {
            first: rect,
            second: None,
        }
    }
}

/// Where everything goes.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Plan {
    /// The sidebar, or `None` (top mode, folded, or too narrow a window for it).
    pub sidebar: Option<Rect>,
    /// The page's card (see the module docs for top mode).
    pub card: Rect,
    /// The toolbar at the top of the card (Left mode only: Top mode lays its own out).
    pub toolbar: Option<Rect>,
    /// What the page itself covers: the card under the toolbar (the whole card in Top mode).
    pub page: Rect,
    /// Split view (#28): where each page on screen goes inside `page`: `page` itself with no
    /// split, else the two panes `split_view::panes` cuts it into (left first; the gap and the
    /// marker bands are between and above them). The page slot cuts its own measured bounds the
    /// same way; this is the plan's view of it (the new-tab page's width reads it).
    pub pages: Pages,
    /// The room the traffic lights take at the window's top-left, or `None` where there are none
    /// to make room for (full screen, or Windows which uses right-side caption buttons).
    pub traffic_room: Option<Rect>,
    /// Height of the sidebar's top header row (`TRAFFIC_ROW_H` on macOS, `WIN_HEADER_ROW_H` on
    /// Windows; `0` in full screen where the chrome band collapses).
    pub sidebar_header_h: f32,
    /// Leading width reserved inside the Left toolbar for OS-specific controls besides the traffic
    /// lights (Windows compact Peel button when the sidebar is folded/squeezed; `0` on macOS).
    pub toolbar_leading_w: f32,
    /// Trailing width reserved on the right side of the toolbar for window controls (`0` on macOS,
    /// `WIN_CAPTION_RESERVE_W` on Windows).
    pub toolbar_right_reserve: f32,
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
    /// How far the toolbar's content starts from its own left edge, to leave the traffic lights
    /// their room: the lights are over the window's first `TRAFFIC_ROOM_W` points when no sidebar
    /// holds them (folded, squeezed), and the toolbar starts at the card's `x`. Nothing where a
    /// sidebar has the lights, where there are none (full screen) and in Top mode (no toolbar here).
    pub fn toolbar_inset(&self) -> f32 {
        match (self.sidebar, self.traffic_room, self.toolbar) {
            (None, Some(room), Some(toolbar)) => (room.x + room.w - toolbar.x).max(0.),
            _ => 0.,
        }
    }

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

/// The rects of the pages in `page`: one, or the two panes of a split at `split`.
fn pages_in(page: Rect, split: Option<(u16, emblem_domain::tabs::SplitAxis)>) -> Pages {
    match split {
        None => Pages::one(page),
        Some((permille, axis)) => {
            let panes = split_view::panes(page, permille, axis, split_view::Side::Left);
            Pages {
                first: panes.left,
                second: Some(panes.right),
            }
        }
    }
}

/// Where everything goes for macOS chrome (see the module docs). Pure, total and never negative.
pub fn plan(i: Input) -> Plan {
    plan_for(i, Chrome::Mac)
}

/// Where everything goes for `chrome` (`Chrome::Mac` or `Chrome::Windows`). Pure, total and never
/// negative (D-01, D-02, D-04, B-05).
pub fn plan_for(i: Input, chrome: Chrome) -> Plan {
    let (w, h) = (dimension(i.window.0), dimension(i.window.1));
    // Full screen: the page reaches every edge; otherwise the frame shows around it.
    let gap = if i.full_screen { 0. } else { CARD_GAP };
    let top_gap = if i.full_screen { 0. } else { CARD_TOP_GAP };
    let radius = if i.left && !i.full_screen {
        CARD_RADIUS
    } else {
        0.
    };
    let traffic_room = match chrome {
        Chrome::Mac => traffic_room(i.full_screen, w, h),
        Chrome::Windows => None,
    };
    let sidebar_header_h = if i.full_screen {
        0.
    } else {
        match chrome {
            Chrome::Mac => TRAFFIC_ROW_H.min(h),
            Chrome::Windows => WIN_HEADER_ROW_H.min(h),
        }
    };
    let toolbar_right_reserve = match chrome {
        Chrome::Mac => 0.,
        Chrome::Windows => WIN_CAPTION_RESERVE_W,
    };

    if !i.left {
        // The strip, the toolbar and the page are laid out by the window; on macOS the lights get
        // their room at the left of the strip, on Windows the compact Peel button leads it.
        return Plan {
            sidebar: None,
            card: Rect { x: 0., y: 0., w, h },
            toolbar: None,
            page: Rect { x: 0., y: 0., w, h },
            pages: pages_in(Rect { x: 0., y: 0., w, h }, i.split),
            traffic_room,
            sidebar_header_h: 0.,
            toolbar_leading_w: 0.,
            toolbar_right_reserve,
            radius,
            squeezed: false,
        };
    }

    // The widest sidebar that still leaves the card its minimum and the frame on the right. If
    // even the narrowest does not fit, the sidebar folds for this frame: squeezed out, which is
    // not the person's fold (the lights stay on macOS, and so does their room).
    let room = w - gap - MIN_CARD_W;
    let fits = room >= SIDEBAR_MIN;
    let sidebar_w = (!i.folded && fits).then(|| asked_sidebar(i.sidebar_w).min(room));
    let left_gap = if sidebar_w.is_some() { 0. } else { gap };
    let card_x = sidebar_w.unwrap_or(left_gap);
    let card_w = (w - card_x - gap).max(1.);
    let card_h = (h - top_gap - gap).max(1.);
    let card = Rect {
        x: card_x,
        y: top_gap,
        w: card_w,
        h: card_h,
    };
    // The toolbar is the card's top; the page is what is under it. A window too short to hold both
    // (far under `WINDOW_MIN_H`) has no toolbar rather than a page of no height.
    let toolbar = (card_h >= TOOLBAR_H + 1.).then_some(Rect {
        h: TOOLBAR_H,
        ..card
    });
    let page = toolbar.map_or(card, |t| Rect {
        x: card.x,
        y: card.y + t.h,
        w: card.w,
        h: card.h - t.h,
    });
    let toolbar_leading_w = match chrome {
        Chrome::Mac => 0.,
        Chrome::Windows if sidebar_w.is_none() => WIN_COMPACT_LEADING_W,
        Chrome::Windows => 0.,
    };
    Plan {
        sidebar: sidebar_w.map(|sw| Rect {
            x: 0.,
            y: 0.,
            w: sw,
            h,
        }),
        card,
        toolbar,
        page,
        pages: pages_in(page, i.split),
        traffic_room,
        sidebar_header_h: if sidebar_w.is_some() {
            sidebar_header_h
        } else {
            0.
        },
        toolbar_leading_w,
        toolbar_right_reserve,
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
            split: None,
        }
    }

    fn rect(x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect { x, y, w, h }
    }

    /// #28: one page rect, the page itself, in every mode and on both OSes; a split asked for cuts
    /// it into its two panes and changes nothing else.
    #[test]
    fn the_plan_has_one_page_rect_without_a_split() {
        for chrome in [Chrome::Mac, Chrome::Windows] {
            for (left, folded, full_screen) in [
                (true, false, false),
                (true, true, false),
                (false, false, false),
                (true, false, true),
            ] {
                let i = Input {
                    left,
                    folded,
                    full_screen,
                    ..input(1200., 800.)
                };
                let p = plan_for(i, chrome);
                assert_eq!(p.pages.first, p.page, "{i:?}");
                assert_eq!(p.pages.second, None, "{i:?}");
                assert_eq!(p.pages, Pages::one(p.page));
                // A split cuts the page into two panes and changes nothing else.
                let asked = plan_for(
                    Input {
                        split: Some((500, emblem_domain::tabs::SplitAxis::Columns)),
                        ..i
                    },
                    chrome,
                );
                let panes = split_view::panes(
                    p.page,
                    500,
                    emblem_domain::tabs::SplitAxis::Columns,
                    split_view::Side::Left,
                );
                assert_eq!(asked.pages.first, panes.left, "{i:?}");
                assert_eq!(asked.pages.second, Some(panes.right), "{i:?}");
                assert_eq!(
                    Plan {
                        pages: p.pages,
                        ..asked
                    },
                    p,
                    "{i:?}"
                );
            }
        }
    }

    #[test]
    fn open_left_window() {
        let p = plan(input(1200., 800.));
        assert_eq!(p.sidebar, Some(rect(0., 0., 200., 800.)));
        assert_eq!(p.card.x, 200.);
        assert_eq!(p.card.y, CARD_TOP_GAP);
        // The frame is visible on the right and at the bottom.
        assert_eq!(1200. - (p.card.x + p.card.w), 6.);
        assert_eq!(800. - (p.card.y + p.card.h), 6.);
        assert_eq!(p.radius, 10.);
        // The lights sit in the sidebar's first row.
        assert_eq!(p.traffic_room, Some(rect(0., 0., 78., 38.)));
        // The toolbar is the card's top, the page what is under it.
        assert_eq!(p.toolbar, Some(rect(200., 3., 994., TOOLBAR_H)));
        assert_eq!(p.page, rect(200., 3. + TOOLBAR_H, 994., 791. - TOOLBAR_H));
        // The lights are over the sidebar, so the toolbar leaves them nothing.
        assert_eq!(p.toolbar_inset(), 0.);
    }

    #[test]
    fn folded_card_fills() {
        let p = plan(Input {
            folded: true,
            ..input(1200., 800.)
        });
        assert_eq!(p.sidebar, None);
        assert_eq!(p.card, rect(6., 3., 1188., 791.));
        assert_eq!(p.radius, 10.);
        // The toolbar spans the card and the lights stay: their room is the toolbar's, so it
        // leaves the first 78 points of the window empty (72 of them are its own).
        assert_eq!(p.toolbar, Some(rect(6., 3., 1188., TOOLBAR_H)));
        assert_eq!(p.traffic_room, Some(rect(0., 0., 78., 38.)));
        assert_eq!(p.toolbar_inset(), 72.);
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
        // The window lays its own toolbar out in Top mode, and the page is the card.
        assert_eq!(p.toolbar, None);
        assert_eq!(p.page, p.card);
        assert_eq!(p.toolbar_inset(), 0.);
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
        let wide = plan(input(200. + CARD_GAP + MIN_CARD_W, 800.));
        assert_eq!(wide.sidebar.map(|s| s.w), Some(200.));
        assert_eq!(wide.card.w, MIN_CARD_W);
    }

    #[test]
    fn very_narrow_folds_for_the_frame() {
        // Even the narrowest sidebar leaves the card under 320 here.
        let p = plan(input(480., 800.));
        assert_eq!(p.sidebar, None);
        assert!(p.card.w >= MIN_CARD_W, "{p:?}");
        // The person did not fold it, so the lights are still there and keep their room, in the
        // toolbar, which spans the card.
        assert!(p.squeezed);
        assert_eq!(p.traffic_room, Some(rect(0., 0., 78., 38.)));
        assert!(p.toolbar.is_some_and(|t| t.w >= MIN_CARD_W));
        assert_eq!(p.toolbar_inset(), 72.);
        // Just wide enough for the narrowest sidebar: it stays.
        let edge = plan(input(SIDEBAR_MIN + CARD_GAP + MIN_CARD_W, 800.));
        assert_eq!(edge.sidebar.map(|s| s.w), Some(SIDEBAR_MIN));
        assert_eq!(edge.card.w, MIN_CARD_W);
        let under = plan(input(SIDEBAR_MIN + CARD_GAP + MIN_CARD_W - 1., 800.));
        assert_eq!(under.sidebar, None);
    }

    /// M2: a sidebar folded by the person and one squeezed out by a narrow window are two states
    /// (the integration reads `squeezed` to tell them apart: ⌘S acts on one and not on the other).
    /// P6: the lights stay in both, in the toolbar's room.
    #[test]
    fn folded_by_the_person_is_not_squeezed_out() {
        // Narrow and folded by the person: not squeezed, the lights keep their room.
        let folded_narrow = plan(Input {
            folded: true,
            ..input(480., 800.)
        });
        assert!(!folded_narrow.squeezed);
        assert_eq!(folded_narrow.sidebar, None);
        assert_eq!(folded_narrow.traffic_room, Some(rect(0., 0., 78., 38.)));
        // Wide and folded: the same.
        let folded = plan(Input {
            folded: true,
            ..input(1200., 800.)
        });
        assert!(!folded.squeezed);
        assert_eq!(folded.traffic_room, Some(rect(0., 0., 78., 38.)));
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

    /// M2 and P6: wherever the lights are visible (every state but full screen) and no sidebar
    /// holds them, the plan keeps their room: the toolbar or the strip gives it to them and makes
    /// it a drag area. Where they are gone (full screen) there is none. The fold no longer hides
    /// them: the toolbar is always there.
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
                        let visible = !full_screen;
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
        assert!(folded.traffic_room.is_some());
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
            // Left mode keeps its toolbar at the very top; nothing to make room for.
            assert_eq!(p.toolbar.is_some(), left, "left {left}");
            assert_eq!(p.toolbar_inset(), 0.);
        }
        // An open sidebar stays (the tabs and the field live in it); the page fills the rest.
        let p = plan(Input {
            full_screen: true,
            ..input(1200., 800.)
        });
        assert_eq!(p.sidebar, Some(rect(0., 0., 200., 800.)));
        assert_eq!(p.card, rect(200., 0., 1000., 800.));
        assert_eq!(p.toolbar, Some(rect(200., 0., 1000., TOOLBAR_H)));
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
        assert_eq!(SIDEBAR_W, 200.);
        assert_eq!(SIDEBAR_MIN, 180.);
        assert_eq!(SIDEBAR_MAX, 420.);
        assert_eq!(points(0), 0.);
        assert_eq!(points(SIDEBAR_WIDTH_MIN), f32::from(180_u16));
        assert_eq!(points(SIDEBAR_WIDTH_MAX), f32::from(420_u16));
        assert_eq!(points(SIDEBAR_WIDTH_DEFAULT), f32::from(200_u16));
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
            (0., CARD_TOP_GAP, 6., 6.)
        );
        let folded = plan(Input {
            folded: true,
            ..input(1200., 800.)
        })
        .gaps((1200., 800.));
        assert_eq!(
            (folded.left, folded.top, folded.right, folded.bottom),
            (6., CARD_TOP_GAP, 6., 6.)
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
        let rects = [
            Some(p.card),
            p.sidebar,
            p.traffic_room,
            p.toolbar,
            Some(p.page),
        ];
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
        // The toolbar and the page are the card, the toolbar above the page, never outside it.
        let inside = |r: Rect| {
            r.x >= p.card.x - 1e-3
                && r.y >= p.card.y - 1e-3
                && r.x + r.w <= p.card.x + p.card.w + 1e-3
                && r.y + r.h <= p.card.y + p.card.h + 1e-3
        };
        assert!(inside(p.page), "{what}: page outside the card {p:?}");
        if let Some(t) = p.toolbar {
            assert!(inside(t), "{what}: toolbar outside the card {p:?}");
            assert!(
                p.page.y >= t.y + t.h - 1e-3,
                "{what}: page under toolbar {p:?}"
            );
        }
        assert!(
            p.toolbar_inset().is_finite() && p.toolbar_inset() >= 0.,
            "{what}"
        );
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
                            split: None,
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

    /// P6: in Left mode the toolbar is the top of the card at every sidebar width, folded, squeezed
    /// and in full screen: as wide as the card, `TOOLBAR_H` high, with the page under it filling
    /// the rest of the card. Top mode has none.
    #[test]
    fn the_toolbar_tops_the_card_in_every_left_state() {
        for width in (480..2000_u16).step_by(13).map(f32::from) {
            for sidebar_w in [SIDEBAR_MIN, SIDEBAR_W, 333., SIDEBAR_MAX] {
                for (folded, full_screen) in
                    [(false, false), (true, false), (false, true), (true, true)]
                {
                    let p = plan(Input {
                        folded,
                        full_screen,
                        sidebar_w,
                        ..input(width, 700.)
                    });
                    let what = format!("{width} {sidebar_w} folded {folded} full {full_screen}");
                    let t = p.toolbar.unwrap_or_else(|| panic!("no toolbar: {what}"));
                    assert_eq!((t.x, t.y, t.w), (p.card.x, p.card.y, p.card.w), "{what}");
                    assert_eq!(t.h, TOOLBAR_H, "{what}");
                    assert_eq!(p.page.x, p.card.x, "{what}");
                    assert_eq!(p.page.w, p.card.w, "{what}");
                    assert_eq!(p.page.y, t.y + t.h, "{what}");
                    assert_eq!(p.page.h, p.card.h - t.h, "{what}");
                    // Nothing of the card is lost between the two.
                    assert_eq!(t.h + p.page.h, p.card.h, "{what}");
                }
            }
            let top = plan(Input {
                left: false,
                ..input(width, 700.)
            });
            assert_eq!(top.toolbar, None);
            assert_eq!(top.page, top.card);
        }
    }

    /// P6: a window too short for a toolbar and a page (far under the window's minimum) has no
    /// toolbar rather than a page of no height.
    #[test]
    fn a_window_too_short_for_a_toolbar_has_none() {
        let short = plan(Input {
            folded: true,
            ..input(900., CARD_TOP_GAP + TOOLBAR_H + CARD_GAP)
        });
        assert_eq!(short.toolbar, None);
        assert_eq!(short.page, short.card);
        // One point more and both fit.
        let fits = plan(Input {
            folded: true,
            ..input(900., CARD_TOP_GAP + TOOLBAR_H + CARD_GAP + 2.)
        });
        assert!(fits.toolbar.is_some());
        assert!(fits.page.h >= 1.);
    }

    /// P6: what the toolbar leaves empty for the lights: nothing while a sidebar holds them (or
    /// there are none: full screen, Top mode), else the lights' room less the toolbar's own offset.
    #[test]
    fn the_toolbar_leaves_the_lights_room_only_where_it_holds_them() {
        let inset = |i: Input| plan(i).toolbar_inset();
        assert_eq!(inset(input(1200., 800.)), 0.);
        assert_eq!(
            inset(Input {
                folded: true,
                ..input(1200., 800.)
            }),
            TRAFFIC_ROOM_W - CARD_GAP
        );
        assert_eq!(inset(input(500., 800.)), TRAFFIC_ROOM_W - CARD_GAP);
        assert_eq!(
            inset(Input {
                folded: true,
                full_screen: true,
                ..input(1200., 800.)
            }),
            0.
        );
        assert_eq!(
            inset(Input {
                left: false,
                ..input(1200., 800.)
            }),
            0.
        );
    }

    #[test]
    fn the_radius_never_exceeds_half_the_card() {
        let p = plan(Input {
            folded: true,
            ..input(14., 14.)
        });
        assert!(p.radius * 2. <= p.card.w.min(p.card.h), "{p:?}");
    }

    /// D-01, D-02, D-04, B-05: side-by-side comparison of macOS and Windows window chrome plans.
    #[test]
    fn mac_and_windows_plans_match_design_d01_d02_d04() {
        // Open Left window: same sidebar & card geometry, different chrome bands.
        let mac = plan_for(input(1200., 800.), Chrome::Mac);
        let win = plan_for(input(1200., 800.), Chrome::Windows);
        assert_eq!(mac.sidebar, win.sidebar);
        assert_eq!(mac.card, win.card);
        assert_eq!(mac.toolbar, win.toolbar);
        assert_eq!(mac.page, win.page);
        assert_eq!(mac.traffic_room, Some(rect(0., 0., 78., 38.)));
        assert_eq!(win.traffic_room, None);
        assert_eq!(mac.sidebar_header_h, 38.);
        assert_eq!(win.sidebar_header_h, 36.);
        assert_eq!(mac.toolbar_right_reserve, 0.);
        assert_eq!(win.toolbar_right_reserve, 108.);
        assert_eq!(mac.toolbar_leading_w, 0.);
        assert_eq!(win.toolbar_leading_w, 0.);

        // Folded Left window: Mac reserves 72 pt in the toolbar for lights; Windows reserves 0 for
        // lights, 34 pt leading for the compact Peel menu button, and 108 pt right for captions.
        let mac_f = plan_for(
            Input {
                folded: true,
                ..input(1200., 800.)
            },
            Chrome::Mac,
        );
        let win_f = plan_for(
            Input {
                folded: true,
                ..input(1200., 800.)
            },
            Chrome::Windows,
        );
        assert_eq!(mac_f.toolbar_inset(), 72.);
        assert_eq!(win_f.toolbar_inset(), 0.);
        assert_eq!(mac_f.toolbar_leading_w, 0.);
        assert_eq!(win_f.toolbar_leading_w, WIN_COMPACT_LEADING_W);
        assert_eq!(win_f.sidebar_header_h, 0.);

        // Full screen: both collapse header chrome and go edge-to-edge.
        let win_fs = plan_for(
            Input {
                full_screen: true,
                ..input(1200., 800.)
            },
            Chrome::Windows,
        );
        assert_eq!(win_fs.sidebar_header_h, 0.);
        assert_eq!(win_fs.traffic_room, None);
        assert_eq!(win_fs.radius, 0.);

        // Top mode: Windows has no traffic room, keeps right caption reserve.
        let win_top = plan_for(
            Input {
                left: false,
                ..input(1200., 800.)
            },
            Chrome::Windows,
        );
        assert_eq!(win_top.traffic_room, None);
        assert_eq!(win_top.toolbar_right_reserve, 108.);
        assert_eq!(win_top.toolbar_leading_w, 0.);

        // Defensive finiteness across extreme inputs on Windows too.
        for (w, h) in [(0., 0.), (480., 360.), (f32::NAN, 800.), (1600., 900.)] {
            for folded in [false, true] {
                let p = plan_for(
                    Input {
                        window: (w, h),
                        folded,
                        ..input(1200., 800.)
                    },
                    Chrome::Windows,
                );
                finite_and_sane(&p, &format!("win {w}x{h} folded {folded}"));
            }
        }
    }
}
