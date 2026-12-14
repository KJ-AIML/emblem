//! Split view (#28): two pages of one strip side by side in the page slot. The pure part of the
//! window's side: where each pane goes, which page is placed where, what a click or a drag of the
//! divider asks the engine, and how a pair is one row of the tab lists.
//!
//! **Which pair is on screen** (`shown`): the pair the selected tab is a page of, while the
//! `split_view` flag is on. The focused page is the selected tab; the partner is the other one.
//! With the flag off, or no pair, everything here answers "one page", and the window draws and
//! places exactly what it did before split view.
//!
//! **Geometry** (`panes`), in points, from the page area's bounds (the slot):
//! - the divider is a `GAP` wide gap between the two panes, drawn by GPUI: nothing GPUI draws may
//!   sit over a native page, so it is room of its own, not a line over the pages;
//! - above each pane a `MARKER_H` band is kept; the focused pane's band has the accent line (the
//!   focus marker);
//! - the left pane is `permille` thousandths of the width left after the gap, the right one the rest;
//! - an unfocused page whose tab waits on a dialog gives the top `ASKING_H` of its pane to the strip
//!   "This page is asking something. Click to answer." (`page_rect`).
//!
//! **Placing** (`placements`): the focused page in its pane, the partner in its own, every other
//! page hidden (the page slot's one reconcile, `page_slot::reconcile`). A blank tab places nothing:
//! the focused one shows the new-tab page in its pane (`Content::NewTab`), an unfocused one the
//! card's ground and "Empty page. Click to type an address." (`Content::Empty`).
//!
//! **Reading the pair.** This reads `Strip.splits` directly (the pair whose page is selected) and
//! not `Strip::on_screen`, so it is true of any strip a test builds; the domain keeps
//! `Strip.splits` to the pairs that hold (`Strip::pairs_hold`, `BrowserState::settle_on_screen`).

use emblem_domain::tabs::split::{PAIR_MAX, PAIR_MIN, SplitAxis, TabPair, clamp_permille};
use emblem_domain::{Strip, Tab};
use emblem_primitives::{SurfaceId, TabId};
use serde_json::{Value, json};

use crate::ui::layout::Rect;
use crate::ui::pages::newtab;

/// The gap between the two panes, where the divider is.
pub const GAP: f32 = 8.;
/// The band kept above each pane for the focus marker.
pub const MARKER_H: f32 = 2.;
/// The strip an unfocused page that waits on a dialog gives from its pane's top.
pub const ASKING_H: f32 = 28.;
/// What that strip says.
pub const ASKING_TEXT: &str = "This page is asking something. Click to answer.";
/// What an unfocused blank pane says.
pub const EMPTY_TEXT: &str = "Empty page. Click to type an address.";
/// The split a double-click on the divider sets.
pub const EVEN: u16 = emblem_domain::tabs::split::PAIR_EVEN;

/// A side of the pair.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Side {
    Left,
    Right,
}

impl Side {
    /// The name `split.focus` takes.
    pub fn name(self) -> &'static str {
        match self {
            Side::Left => "left",
            Side::Right => "right",
        }
    }

    pub fn other(self) -> Side {
        match self {
            Side::Left => Side::Right,
            Side::Right => Side::Left,
        }
    }
}

/// The pair on screen and which of its pages has the focus (the selected tab).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Shown {
    pub pair: TabPair,
    pub focused: Side,
}

impl Shown {
    pub fn tab(&self, side: Side) -> TabId {
        match side {
            Side::Left => self.pair.left,
            Side::Right => self.pair.right,
        }
    }

    pub fn focused_tab(&self) -> TabId {
        self.tab(self.focused)
    }

    pub fn partner_tab(&self) -> TabId {
        self.tab(self.focused.other())
    }
}

/// The pair `strip` shows, with `split_on` the `split_view` flag: the pair the selected tab is a
/// page of. `None` with the flag off, with no selection, or when the selected tab is in no pair.
pub fn shown(strip: &Strip, split_on: bool) -> Option<Shown> {
    // The domain's one rule for "the pair on screen" (flag on, the selected tab in a pair).
    let pair = *strip.shown_pair(split_on)?;
    let selected = strip.selected?;
    let focused = if pair.left == selected {
        Side::Left
    } else {
        Side::Right
    };
    Some(Shown { pair, focused })
}

/// Where the parts of a split go in the page area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Panes {
    /// The left pane, under its marker band.
    pub left: Rect,
    /// The right pane, under its marker band.
    pub right: Rect,
    /// The gap between them, the area's whole height: the divider's hit area.
    pub divider: Rect,
    /// The focused pane's marker band.
    pub marker: Rect,
}

impl Panes {
    pub fn pane(&self, side: Side) -> Rect {
        match side {
            Side::Left => self.left,
            Side::Right => self.right,
        }
    }
}

/// A length that can be handed on: finite and not negative.
fn sane(v: f32) -> f32 {
    if v.is_finite() { v.max(0.) } else { 0. }
}

/// `n` thousandths, as a fraction.
fn fraction(permille: u16) -> f32 {
    f32::from(clamp_permille(permille)) / 1000.
}

/// Cuts `bounds` into the two panes, the divider's gap and the focused pane's marker band (see the
/// module docs). `permille` is clamped to `PAIR_MIN ..= PAIR_MAX`.
///
/// - For `SplitAxis::Columns` (side by side): `left`, the vertical `GAP`, and `right` fill `bounds`
///   horizontally; each pane sits under a `MARKER_H` band.
/// - For `SplitAxis::Rows` (stacked top / bottom): `left` (top), the horizontal `GAP`, and `right`
///   (bottom) fill `bounds` vertically; each pane sits under its own `MARKER_H` band.
///
/// Never negative, never NaN.
pub fn panes(bounds: Rect, permille: u16, axis: SplitAxis, focused: Side) -> Panes {
    let (x, y, w, h) = (
        if bounds.x.is_finite() { bounds.x } else { 0. },
        if bounds.y.is_finite() { bounds.y } else { 0. },
        sane(bounds.w),
        sane(bounds.h),
    );
    match axis {
        SplitAxis::Columns => {
            let gap = GAP.min(w);
            let room = w - gap;
            let left_w = room * fraction(permille);
            let right_w = room - left_w;
            let band = MARKER_H.min(h);
            let pane_h = h - band;
            let left = Rect {
                x,
                y: y + band,
                w: left_w,
                h: pane_h,
            };
            let divider = Rect {
                x: x + left_w,
                y,
                w: gap,
                h,
            };
            let right = Rect {
                x: x + left_w + gap,
                y: y + band,
                w: right_w,
                h: pane_h,
            };
            let pane = if focused == Side::Left { left } else { right };
            Panes {
                left,
                right,
                divider,
                marker: Rect {
                    x: pane.x,
                    y,
                    w: pane.w,
                    h: band,
                },
            }
        }
        SplitAxis::Rows => {
            let gap = GAP.min(h);
            let room = h - gap;
            let top_slot = room * fraction(permille);
            let bottom_slot = room - top_slot;
            let top_band = MARKER_H.min(top_slot);
            let bottom_band = MARKER_H.min(bottom_slot);
            let left = Rect {
                x,
                y: y + top_band,
                w,
                h: top_slot - top_band,
            };
            let divider = Rect {
                x,
                y: y + top_slot,
                w,
                h: gap,
            };
            let right_top = y + top_slot + gap;
            let right = Rect {
                x,
                y: right_top + bottom_band,
                w,
                h: bottom_slot - bottom_band,
            };
            let marker = if focused == Side::Left {
                Rect {
                    x,
                    y,
                    w,
                    h: top_band,
                }
            } else {
                Rect {
                    x,
                    y: right_top,
                    w,
                    h: bottom_band,
                }
            };
            Panes {
                left,
                right,
                divider,
                marker,
            }
        }
    }
}

/// Where a pane's page goes: the whole pane, or what is under the asking strip when the page waits
/// on a dialog that is not shown (it is not the focused page).
pub fn page_rect(pane: Rect, asking: bool) -> Rect {
    if !asking {
        return pane;
    }
    let strip = ASKING_H.min(pane.h);
    Rect {
        y: pane.y + strip,
        h: pane.h - strip,
        ..pane
    }
}

/// Does the partner's tab wait on a dialog (which only the focused page's banner shows)?
pub fn asking(tab: &Tab) -> bool {
    !tab.dialogs.is_empty()
}

/// The surface the slot places for `tab`, if it is a page with a view: not a blank tab, which
/// shows the new-tab page (focused) or the empty pane (unfocused).
fn placed(tab: &Tab) -> Option<SurfaceId> {
    (!newtab::shows(tab)).then_some(tab.surface).flatten()
}

/// The surfaces to place this frame and where, the focused one first: the selected tab's page over
/// `bounds` with no pair on screen (as before split view), else each page in its pane. `permille`
/// is the split to draw (a divider being dragged shows its own; `None` is the pair's).
pub fn placements(
    strip: &Strip,
    split_on: bool,
    bounds: Rect,
    permille: Option<u16>,
) -> Vec<(SurfaceId, Rect)> {
    let Some(shown) = shown(strip, split_on) else {
        return newtab::placed_surface(strip)
            .map(|s| (s, bounds))
            .into_iter()
            .collect();
    };
    let cut = panes(
        bounds,
        permille.unwrap_or(shown.pair.permille),
        shown.pair.axis,
        shown.focused,
    );
    let mut out = Vec::with_capacity(2);
    if let Some(s) = strip.get(shown.focused_tab()).and_then(placed) {
        out.push((s, cut.pane(shown.focused)));
    }
    let partner = shown.focused.other();
    if let Some(tab) = strip.get(shown.partner_tab())
        && let Some(s) = placed(tab)
    {
        out.push((s, page_rect(cut.pane(partner), asking(tab))));
    }
    out
}

/// What a pane draws itself (the page, when it has one, is a native view the slot places).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Content {
    /// A web page (placed by the reconcile) or an internal page (the slot draws it).
    Page,
    /// The new-tab page: only ever in the focused pane (one `NewTabSlot` per window).
    NewTab,
    /// An unfocused blank tab: the card's ground and `EMPTY_TEXT`.
    Empty,
}

/// What each pane of the pair on screen draws, left then right.
pub fn contents(strip: &Strip, shown: Shown) -> [Content; 2] {
    let of = |side: Side| {
        let blank = strip.get(shown.tab(side)).is_some_and(newtab::shows);
        match (blank, side == shown.focused) {
            (false, _) => Content::Page,
            (true, true) => Content::NewTab,
            (true, false) => Content::Empty,
        }
    };
    [of(Side::Left), of(Side::Right)]
}

/// The command a click in a page asks for: in the partner's page, `split.focus` to its side; in
/// the focused page (or with no pair on screen), nothing new.
pub fn click_command(
    strip: &Strip,
    split_on: bool,
    surface: SurfaceId,
) -> Option<(&'static str, Value)> {
    let shown = shown(strip, split_on)?;
    let partner = strip.get(shown.partner_tab())?;
    (partner.surface == Some(surface)).then(|| focus_command(shown.focused.other()))
}

/// `split.focus {side}`.
pub fn focus_command(side: Side) -> (&'static str, Value) {
    ("split.focus", json!({ "side": side.name() }))
}

/// The rect the sign-in offer list and the save prompt anchor on: the focused pane's (under its
/// marker band) while a pair is on screen, else the whole page area.
pub fn anchor_rect(strip: &Strip, split_on: bool, bounds: Rect, permille: Option<u16>) -> Rect {
    match shown(strip, split_on) {
        Some(shown) => panes(
            bounds,
            permille.unwrap_or(shown.pair.permille),
            shown.pair.axis,
            shown.focused,
        )
        .pane(shown.focused),
        None => bounds,
    }
}

// ---- the divider -------------------------------------------------------------------------------

/// A drag of the divider: where the pointer and the split were when the press began, and the
/// width that is shared out.
#[derive(Debug, Clone, Copy, PartialEq)]
struct DividerPress {
    start_x: f32,
    start_permille: u16,
    room: f32,
}

/// The divider as a state machine: what the pointer did to it and which `split.resize` that asks
/// for. Pure, so "the panes follow the drag live, and one command goes on release" is a test.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Divider {
    press: Option<DividerPress>,
    /// The split the drag shows meanwhile: view state, not the state's until the release.
    live: Option<u16>,
}

/// The split a drag from `start_x` (with the split at `start`) to `x` asks for, over a page area
/// `width` points wide: the pointer's travel as thousandths of the width the panes share, clamped.
pub fn drag_permille(start: u16, start_x: f32, x: f32, width: f32) -> u16 {
    let room = sane(width) - GAP;
    let start = clamp_permille(start);
    if room <= 0. || !x.is_finite() || !start_x.is_finite() {
        return start;
    }
    let to = f32::from(start) + (x - start_x) / room * 1000.;
    let to = to.round().clamp(f32::from(PAIR_MIN), f32::from(PAIR_MAX));
    // In range by the clamp; the walk keeps `as` out.
    (PAIR_MIN..=PAIR_MAX)
        .find(|n| f32::from(*n) >= to)
        .unwrap_or(PAIR_MAX)
}

impl Divider {
    pub fn is_dragging(&self) -> bool {
        self.press.is_some()
    }

    /// The split the drag shows, while one is going.
    pub fn live(&self) -> Option<u16> {
        self.live
    }

    /// A press at `x` on the divider, the split being `permille` over an area `width` wide: a drag
    /// begins. A double-click evens the split instead, which is the one command it asks for.
    pub fn press(&mut self, click_count: usize, x: f32, permille: u16, width: f32) -> Option<u16> {
        if click_count >= 2 {
            *self = Divider::default();
            return Some(EVEN);
        }
        self.press = Some(DividerPress {
            start_x: x,
            start_permille: permille,
            room: width,
        });
        self.live = None;
        None
    }

    /// The pointer is at `x`: the live split follows it (`.0`: it changed, redraw). A move with the
    /// button up (it went up where nobody heard) ends the drag as a release (`.1`). No command
    /// on any other move.
    pub fn moved(&mut self, x: f32, left_down: bool) -> (bool, Option<u16>) {
        let Some(press) = self.press else {
            return (false, None);
        };
        if !left_down {
            return (true, self.release());
        }
        let to = drag_permille(press.start_permille, press.start_x, x, press.room);
        let changed = self.live != Some(to);
        self.live = Some(to);
        (changed, None)
    }

    /// The button goes up: the drag's one `split.resize`, with the split shown, if it moved at all.
    pub fn release(&mut self) -> Option<u16> {
        let was = self.press.take();
        let live = self.live.take();
        was.and(live)
    }
}

/// `split.resize {permille}`.
pub fn resize_command(permille: u16) -> (&'static str, Value) {
    ("split.resize", json!({ "permille": permille }))
}

// ---- a pair as one row ---------------------------------------------------------------------------

/// A row of a tab list (the sidebar's list, its other Space's layer, the top strip): one tab, or a
/// pair drawn as one (positions in the whole strip, left first).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Row {
    Tab(usize),
    Pair { left: usize, right: usize },
}

impl Row {
    /// The row's first position in the strip.
    pub fn first(self) -> usize {
        match self {
            Row::Tab(i) | Row::Pair { left: i, .. } => i,
        }
    }

    /// The row's last position in the strip.
    pub fn last(self) -> usize {
        match self {
            Row::Tab(i) | Row::Pair { right: i, .. } => i,
        }
    }

    pub fn holds(self, index: usize) -> bool {
        (self.first()..=self.last()).contains(&index)
    }
}

/// The positions `indices` (in the strip's order) as rows: with `split_on`, a pair whose two pages
/// are next to each other among them is one row; with the flag off every tab is its own row (a
/// pair is drawn as two plain tabs).
pub fn rows(strip: &Strip, split_on: bool, indices: &[usize]) -> Vec<Row> {
    let mut out = Vec::with_capacity(indices.len());
    let mut i = 0;
    while let Some(&index) = indices.get(i) {
        let pair = split_on
            .then(|| strip.tabs.get(index))
            .flatten()
            .and_then(|t| strip.splits.iter().find(|p| p.left == t.id));
        let next = indices.get(i + 1).copied();
        match (pair, next) {
            (Some(p), Some(n))
                if n == index + 1 && strip.tabs.get(n).is_some_and(|t| t.id == p.right) =>
            {
                out.push(Row::Pair {
                    left: index,
                    right: n,
                });
                i += 2;
            }
            _ => {
                out.push(Row::Tab(index));
                i += 1;
            }
        }
    }
    out
}

/// The tab a click on a pair row selects: the page used last (the newer `last_used`; the left one
/// on a tie).
pub fn pair_click_target(left: &Tab, right: &Tab) -> TabId {
    if right.last_used > left.last_used {
        right.id
    } else {
        left.id
    }
}

/// The `to` of the one `tab.move` a drop onto `onto` sends for the tab (or the pair, by its left
/// page) at `from`: where `onto` starts when the dragged row comes from below it, where it ends
/// when it comes from above, so the dragged row lands beside `onto`, never between a pair's pages.
/// For a one-tab row this is the row's own position, as before split view.
pub fn drop_to(from: Option<usize>, onto: Row) -> usize {
    match from {
        Some(from) if from < onto.first() => onto.last(),
        _ => onto.first(),
    }
}

/// The one command a drop of the dragged row (a tab, or either half of a pair — normalised to its
/// left page so the engine moves the pair as one row both ways) onto `onto` sends: `tab.move
/// {id, to}` (`drop_to`). Nothing for a drop on its own row.
pub fn drop_command(strip: &Strip, dragged: TabId, onto: Row) -> Option<(&'static str, Value)> {
    let moved = strip.pair_of(dragged).map_or(dragged, |p| p.left);
    let from = strip.position(moved);
    if from.is_some_and(|f| onto.holds(f)) {
        return None;
    }
    Some((
        "tab.move",
        json!({ "id": moved.0, "to": drop_to(from, onto) }),
    ))
}

/// The one command a drop onto one half (`target_half`) of a sidebar pair row (`onto`) sends:
/// - dragging the partner half onto this half swaps the pair (`split.swap {tab}`);
/// - dropping a half onto itself does nothing;
/// - dropping any other tab or pair onto either half keeps the pair row's rule (`drop_command`:
///   lands beside the pair, never between its pages).
pub fn pair_half_drop_command(
    strip: &Strip,
    dragged: TabId,
    target_half: TabId,
    onto: Row,
) -> Option<(&'static str, Value)> {
    if dragged == target_half {
        return None;
    }
    if strip
        .pair_of(target_half)
        .is_some_and(|p| p.partner(target_half) == Some(dragged))
    {
        return Some(("split.swap", json!({ "tab": target_half.0 })));
    }
    drop_command(strip, dragged, onto)
}

/// The fraction of a sidebar tab row's height at the top and bottom edges that triggers a plain
/// reorder instead of joining into a split pair (between 25% and 75% joins; outside reorders).
pub const ROW_EDGE_BAND: f32 = 0.25;

/// Where a drag over a sidebar plain tab row will land when `split_view` is on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowDropZone {
    /// Top 25% of the row: reorder before/at this row (`tab.move`).
    ReorderAbove,
    /// Middle 50%, left half: join as the left page of a new pair (`split.join {side: "left"}`).
    JoinLeft,
    /// Middle 50%, right half: join as the right page of a new pair (`split.join {side: "right"}`).
    JoinRight,
    /// Bottom 25% of the row: reorder after/at this row (`tab.move`).
    ReorderBelow,
}

/// Height in points of the top and bottom reorder bands of a sidebar row (`ROW_EDGE_BAND` of its
/// height, so the middle 50% joins into a split and the top/bottom 25% reorder).
pub fn edge_band_height(row_height: f32) -> f32 {
    sane(row_height) * ROW_EDGE_BAND
}

/// Whether `dragged` and `target` may be joined into a split pair — mirrors `split.join`'s engine
/// rules (`can_split` for both, same privacy, not the same tab). Used both to decide a drop and to
/// gate the left/right half drag-over highlight so a refused join is never offered.
pub fn can_join(strip: &Strip, dragged: TabId, target: TabId) -> bool {
    if dragged == target || !strip.can_split(dragged) || !strip.can_split(target) {
        return false;
    }
    matches!(
        (strip.get(dragged), strip.get(target)),
        (Some(a), Some(b)) if a.private == b.private
    )
}

/// The one command a drop onto a sidebar plain tab row (`target` at `index`) in `zone` sends:
/// - with `split_on`, `!whole_pair`, `can_join(strip, dragged, target)`, and `zone` in the middle
///   band (`JoinLeft` / `JoinRight`): `split.join {tab, with, side}`;
/// - otherwise (edge bands, flag off, dragging a whole pair row, or an unjoinable pair such as a
///   pin, internal page, reader or mixed privacy): `drop_command` (`tab.move`).
///
/// Nothing for a tab dropped on itself.
pub fn tab_row_drop_command(
    strip: &Strip,
    split_on: bool,
    dragged: TabId,
    whole_pair: bool,
    target: TabId,
    index: usize,
    zone: RowDropZone,
) -> Option<(&'static str, Value)> {
    if dragged == target {
        return None;
    }
    if split_on && !whole_pair && can_join(strip, dragged, target) {
        let side = match zone {
            RowDropZone::JoinLeft => Some("left"),
            RowDropZone::JoinRight => Some("right"),
            RowDropZone::ReorderAbove | RowDropZone::ReorderBelow => None,
        };
        if let Some(side) = side {
            return Some((
                "split.join",
                json!({ "tab": dragged.0, "with": target.0, "side": side }),
            ));
        }
    }
    drop_command(strip, dragged, Row::Tab(index))
}

/// The label of a pair row: "Left | Right".
pub fn pair_label(left: &str, right: &str) -> String {
    format!("{left} | {right}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::layout::{self, Chrome};
    use emblem_domain::Life;
    use emblem_primitives::{Millis, SiteUrl};

    /// A web tab with a view (`surface` = 10 × id), last used at `used`.
    fn web(id: u64, used: u64) -> Tab {
        let mut t = Tab::new(TabId(id), Millis(used));
        t.life = Life::Active;
        t.url = SiteUrl::parse(&format!("https://site{id}.example/")).ok();
        t.surface = Some(SurfaceId(10 * id));
        t
    }

    /// A blank tab (the new-tab page).
    fn blank(id: u64) -> Tab {
        Tab::new(TabId(id), Millis(0))
    }

    /// Tabs 1..=4 (web), tabs 2 and 3 paired at `permille`, `selected` selected.
    fn paired(selected: u64, permille: u16) -> Strip {
        Strip {
            tabs: (1..=4).map(|id| web(id, id)).collect(),
            selected: Some(TabId(selected)),
            splits: vec![TabPair::new(TabId(2), TabId(3), permille)],
            ..Strip::default()
        }
    }

    fn area() -> Rect {
        Rect {
            x: 200.,
            y: 40.,
            w: 808.,
            h: 600.,
        }
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() < 0.01
    }

    #[test]
    fn the_pair_on_screen_is_the_selected_tabs_and_only_with_the_flag() {
        let s = paired(3, 500);
        let shown = shown(&s, true).unwrap();
        assert_eq!(shown.focused, Side::Right);
        assert_eq!(shown.focused_tab(), TabId(3));
        assert_eq!(shown.partner_tab(), TabId(2));
        assert_eq!(
            super::shown(&paired(2, 500), true).unwrap().focused,
            Side::Left
        );
        // The flag off: a pair is two plain tabs. A tab outside the pair: nothing on screen.
        assert_eq!(super::shown(&s, false), None);
        assert_eq!(super::shown(&paired(1, 500), true), None);
        assert_eq!(super::shown(&Strip::default(), true), None);
    }

    /// Two rects plus the 8 pt gap plus the 2 pt marker bands fill the area exactly, for the page
    /// area of both OSes' plans; the marker is over the focused pane only.
    #[test]
    fn the_panes_the_gap_and_the_marker_fill_the_page_area_on_both_oses() {
        for chrome in [Chrome::Mac, Chrome::Windows] {
            for left in [true, false] {
                let plan = layout::plan_for(
                    layout::Input {
                        window: (1280., 800.),
                        left,
                        folded: false,
                        full_screen: false,
                        sidebar_w: layout::SIDEBAR_W,
                        split: Some((300, SplitAxis::Columns)),
                    },
                    chrome,
                );
                let page = plan.page;
                for focused in [Side::Left, Side::Right] {
                    let p = panes(page, 300, SplitAxis::Columns, focused);
                    assert!(close(p.left.w + p.divider.w + p.right.w, page.w));
                    assert_eq!(p.divider.w, GAP);
                    assert!(close(p.left.x, page.x));
                    assert!(close(p.divider.x, p.left.x + p.left.w));
                    assert!(close(p.right.x, p.divider.x + GAP));
                    assert!(close(p.right.x + p.right.w, page.x + page.w));
                    for pane in [p.left, p.right] {
                        assert!(close(pane.y, page.y + MARKER_H));
                        assert!(close(pane.h + MARKER_H, page.h));
                    }
                    assert!(close(p.divider.h, page.h));
                    assert!(close(p.left.w, (page.w - GAP) * 0.3));
                    let pane = p.pane(focused);
                    assert_eq!((p.marker.x, p.marker.w), (pane.x, pane.w));
                    assert_eq!((p.marker.y, p.marker.h), (page.y, MARKER_H));
                }
                // The plan's own pages are those panes (left first).
                let p = panes(page, 300, SplitAxis::Columns, Side::Left);
                assert_eq!(plan.pages.first, p.left);
                assert_eq!(plan.pages.second, Some(p.right));

                // Stacked (Rows): top pane + horizontal gap + bottom pane fill the area vertically
                // on both OSes, each under its own 2 pt marker band, full width.
                let rows_plan = layout::plan_for(
                    layout::Input {
                        window: (1280., 800.),
                        left,
                        folded: false,
                        full_screen: false,
                        sidebar_w: layout::SIDEBAR_W,
                        split: Some((300, SplitAxis::Rows)),
                    },
                    chrome,
                );
                for focused in [Side::Left, Side::Right] {
                    let p = panes(page, 300, SplitAxis::Rows, focused);
                    let top_slot = (page.h - GAP) * 0.3;
                    let bottom_slot = (page.h - GAP) - top_slot;
                    assert!(close(
                        p.left.h + MARKER_H + p.divider.h + p.right.h + MARKER_H,
                        page.h
                    ));
                    assert_eq!(p.divider.h, GAP);
                    assert!(close(p.divider.w, page.w));
                    assert!(close(p.left.x, page.x));
                    assert!(close(p.right.x, page.x));
                    assert!(close(p.left.w, page.w));
                    assert!(close(p.right.w, page.w));
                    assert!(close(p.left.y, page.y + MARKER_H));
                    assert!(close(p.left.h, top_slot - MARKER_H));
                    assert!(close(p.divider.y, page.y + top_slot));
                    assert!(close(p.right.y, p.divider.y + GAP + MARKER_H));
                    assert!(close(p.right.h, bottom_slot - MARKER_H));
                    assert!(close(p.right.y + p.right.h, page.y + page.h));
                    let expected_marker_y = if focused == Side::Left {
                        page.y
                    } else {
                        p.divider.y + GAP
                    };
                    assert!(close(p.marker.y, expected_marker_y));
                    assert_eq!(
                        (p.marker.x, p.marker.w, p.marker.h),
                        (page.x, page.w, MARKER_H)
                    );
                }
                let p_rows = panes(page, 300, SplitAxis::Rows, Side::Left);
                assert_eq!(rows_plan.pages.first, p_rows.left);
                assert_eq!(rows_plan.pages.second, Some(p_rows.right));
            }
        }
    }

    #[test]
    fn the_split_is_clamped_and_nothing_is_negative() {
        let low = panes(area(), 0, SplitAxis::Columns, Side::Left);
        assert!(close(
            low.left.w,
            (area().w - GAP) * f32::from(PAIR_MIN) / 1000.
        ));
        let high = panes(area(), 1000, SplitAxis::Columns, Side::Left);
        assert!(close(
            high.left.w,
            (area().w - GAP) * f32::from(PAIR_MAX) / 1000.
        ));
        let low_r = panes(area(), 0, SplitAxis::Rows, Side::Left);
        assert!(close(
            low_r.left.h + MARKER_H,
            (area().h - GAP) * f32::from(PAIR_MIN) / 1000.
        ));
        let high_r = panes(area(), 1000, SplitAxis::Rows, Side::Left);
        assert!(close(
            high_r.left.h + MARKER_H,
            (area().h - GAP) * f32::from(PAIR_MAX) / 1000.
        ));
        for axis in [SplitAxis::Columns, SplitAxis::Rows] {
            for bad in [
                Rect {
                    x: f32::NAN,
                    y: 0.,
                    w: f32::INFINITY,
                    h: -5.,
                },
                Rect {
                    x: 0.,
                    y: 0.,
                    w: 3.,
                    h: 1.,
                },
            ] {
                let p = panes(bad, 500, axis, Side::Right);
                for r in [p.left, p.right, p.divider, p.marker] {
                    assert!(r.x.is_finite() && r.y.is_finite());
                    assert!(r.w >= 0. && r.h >= 0., "{axis:?} {r:?}");
                }
            }
        }
    }

    #[test]
    fn a_drag_maps_to_thousandths_and_a_double_click_evens_the_split() {
        let width = 808.;
        // 80 points of 800 shared: 100 thousandths.
        assert_eq!(drag_permille(500, 600., 680., width), 600);
        assert_eq!(drag_permille(500, 600., 520., width), 400);
        assert_eq!(drag_permille(500, 600., 5_000., width), PAIR_MAX);
        assert_eq!(drag_permille(500, 600., -5_000., width), PAIR_MIN);
        assert_eq!(drag_permille(500, 600., f32::NAN, width), 500);
        assert_eq!(drag_permille(500, 600., 700., 4.), 500);

        let mut d = Divider::default();
        assert_eq!(d.press(1, 600., 500, width), None);
        assert!(d.is_dragging());
        // Live: every move redraws, none sends a command.
        assert_eq!(d.moved(640., true), (true, None));
        assert_eq!(d.live(), Some(550));
        assert_eq!(d.moved(640., true), (false, None));
        assert_eq!(d.moved(680., true), (true, None));
        // One command on release, with the split shown.
        assert_eq!(d.release(), Some(600));
        assert_eq!(d, Divider::default());
        // A press with no move asks nothing.
        d.press(1, 600., 500, width);
        assert_eq!(d.release(), None);
        // The button went up where nobody heard: the next move ends the drag.
        d.press(1, 600., 500, width);
        d.moved(520., true);
        assert_eq!(d.moved(530., false), (true, Some(400)));
        assert!(!d.is_dragging());
        // A double-click: 500, at once.
        assert_eq!(d.press(2, 600., 300, width), Some(EVEN));
        assert!(!d.is_dragging());
        assert_eq!(
            resize_command(600),
            ("split.resize", json!({ "permille": 600 }))
        );
    }

    /// The reconcile's input: both pages in their panes, the focused first; the flag off places
    /// only the selected page over the whole area, as before split view.
    #[test]
    fn both_pages_are_placed_in_their_panes_and_the_flag_off_places_one() {
        let s = paired(3, 400);
        let p = panes(area(), 400, SplitAxis::Columns, Side::Right);
        assert_eq!(
            placements(&s, true, area(), None),
            [(SurfaceId(30), p.right), (SurfaceId(20), p.left)]
        );
        // A divider being dragged shows its own split.
        let live = panes(area(), 700, SplitAxis::Columns, Side::Right);
        assert_eq!(
            placements(&s, true, area(), Some(700)),
            [(SurfaceId(30), live.right), (SurfaceId(20), live.left)]
        );
        // Stacked (Rows): both pages placed vertically.
        let mut s_rows = s.clone();
        s_rows.splits[0].axis = SplitAxis::Rows;
        let pr = panes(area(), 400, SplitAxis::Rows, Side::Right);
        assert_eq!(
            placements(&s_rows, true, area(), None),
            [(SurfaceId(30), pr.right), (SurfaceId(20), pr.left)]
        );
        assert_eq!(
            placements(&s, false, area(), None),
            [(SurfaceId(30), area())]
        );
        assert_eq!(
            placements(&paired(4, 400), true, area(), None),
            [(SurfaceId(40), area())]
        );
        assert!(placements(&Strip::default(), true, area(), None).is_empty());
    }

    #[test]
    fn an_unfocused_page_that_asks_gives_its_top_to_the_strip() {
        let mut s = paired(3, 500);
        let p = panes(area(), 500, SplitAxis::Columns, Side::Right);
        s.get_mut(TabId(2))
            .unwrap()
            .dialogs
            .push(emblem_domain::dialogs::Dialog {
                id: emblem_primitives::DialogId(1),
                kind: emblem_domain::dialogs::DialogKind::Alert {
                    message: "hi".to_owned(),
                },
                origin: SiteUrl::parse("https://site2.example/").unwrap(),
            });
        let placed = placements(&s, true, area(), None);
        assert_eq!(placed[1].1, page_rect(p.left, true));
        assert!(close(placed[1].1.y, p.left.y + ASKING_H));
        assert!(close(placed[1].1.h, p.left.h - ASKING_H));
        // The focused page's own dialog is the banner's: its pane stays whole.
        s.selected = Some(TabId(2));
        let p = panes(area(), 500, SplitAxis::Columns, Side::Left);
        assert_eq!(
            placements(&s, true, area(), None)[0],
            (SurfaceId(20), p.left)
        );
        assert_eq!(page_rect(p.left, false), p.left);
    }

    /// The new-tab page is drawn only in the focused pane: an unfocused blank pane is the empty
    /// one, and a blank tab places no view in either.
    #[test]
    fn the_new_tab_page_is_only_in_the_focused_pane() {
        let mut s = paired(3, 500);
        s.tabs[2] = blank(3);
        let shown_r = shown(&s, true).unwrap();
        assert_eq!(contents(&s, shown_r), [Content::Page, Content::NewTab]);
        assert_eq!(placements(&s, true, area(), None).len(), 1);
        s.selected = Some(TabId(2));
        let shown_l = shown(&s, true).unwrap();
        assert_eq!(contents(&s, shown_l), [Content::Page, Content::Empty]);
        s.tabs[1] = blank(2);
        assert_eq!(contents(&s, shown_l), [Content::NewTab, Content::Empty]);
        assert!(placements(&s, true, area(), None).is_empty());
    }

    #[test]
    fn a_click_in_the_partners_page_focuses_its_side_and_in_the_focused_one_nothing() {
        let s = paired(3, 500);
        assert_eq!(
            click_command(&s, true, SurfaceId(20)),
            Some(("split.focus", json!({ "side": "left" })))
        );
        assert_eq!(click_command(&s, true, SurfaceId(30)), None);
        assert_eq!(click_command(&s, true, SurfaceId(40)), None);
        assert_eq!(
            click_command(&paired(2, 500), true, SurfaceId(30)),
            Some(("split.focus", json!({ "side": "right" })))
        );
        assert_eq!(click_command(&s, false, SurfaceId(20)), None);
    }

    #[test]
    fn the_offer_and_save_anchor_is_the_focused_pane() {
        let s = paired(3, 350);
        assert_eq!(
            anchor_rect(&s, true, area(), None),
            panes(area(), 350, SplitAxis::Columns, Side::Right).right
        );
        assert_eq!(
            anchor_rect(&paired(2, 350), true, area(), None),
            panes(area(), 350, SplitAxis::Columns, Side::Left).left
        );
        let mut s_rows = s.clone();
        s_rows.splits[0].axis = SplitAxis::Rows;
        assert_eq!(
            anchor_rect(&s_rows, true, area(), None),
            panes(area(), 350, SplitAxis::Rows, Side::Right).right
        );
        assert_eq!(anchor_rect(&s, false, area(), None), area());
        assert_eq!(anchor_rect(&paired(1, 350), true, area(), None), area());
    }

    #[test]
    fn a_pair_is_one_row_with_the_flag_and_two_without() {
        let s = paired(1, 500);
        let all: Vec<usize> = (0..4).collect();
        assert_eq!(
            rows(&s, true, &all),
            [Row::Tab(0), Row::Pair { left: 1, right: 2 }, Row::Tab(3)]
        );
        assert_eq!(
            rows(&s, false, &all),
            [Row::Tab(0), Row::Tab(1), Row::Tab(2), Row::Tab(3)]
        );
        // A page missing from the rows (a pin's place) is no pair row.
        assert_eq!(
            rows(&s, true, &[0, 1, 3]),
            [Row::Tab(0), Row::Tab(1), Row::Tab(3)]
        );
        let row = Row::Pair { left: 1, right: 2 };
        assert!(row.holds(1) && row.holds(2) && !row.holds(3));
    }

    #[test]
    fn a_pair_row_selects_the_page_used_last_and_drops_beside_its_neighbour() {
        let (a, b) = (web(2, 5), web(3, 9));
        assert_eq!(pair_click_target(&a, &b), TabId(3));
        assert_eq!(pair_click_target(&web(2, 9), &web(3, 5)), TabId(2));
        assert_eq!(pair_click_target(&web(2, 7), &web(3, 7)), TabId(2));
        let pair = Row::Pair { left: 1, right: 2 };
        // A tab from above lands after the pair; from below, before it: never between its pages.
        assert_eq!(drop_to(Some(0), pair), 2);
        assert_eq!(drop_to(Some(3), pair), 1);
        // A one-tab row: its own position, as before.
        assert_eq!(drop_to(Some(0), Row::Tab(3)), 3);
        assert_eq!(drop_to(Some(5), Row::Tab(3)), 3);
        assert_eq!(drop_to(None, pair), 1);
        assert_eq!(pair_label("Left", "Right"), "Left | Right");
    }

    /// Dragging a pair's row is one `tab.move` of its left page; a tab dropped on the pair's row is
    /// one `tab.move` beside it; a drop on its own row is nothing.
    #[test]
    fn a_drop_is_one_tab_move() {
        let s = paired(1, 500);
        let pair = Row::Pair { left: 1, right: 2 };
        assert_eq!(
            drop_command(&s, TabId(2), Row::Tab(3)),
            Some(("tab.move", json!({ "id": 2, "to": 3 })))
        );
        assert_eq!(
            drop_command(&s, TabId(2), Row::Tab(0)),
            Some(("tab.move", json!({ "id": 2, "to": 0 })))
        );
        assert_eq!(
            drop_command(&s, TabId(4), pair),
            Some(("tab.move", json!({ "id": 4, "to": 1 })))
        );
        assert_eq!(
            drop_command(&s, TabId(1), pair),
            Some(("tab.move", json!({ "id": 1, "to": 2 })))
        );
        assert_eq!(drop_command(&s, TabId(3), pair), None);
        assert_eq!(drop_command(&s, TabId(4), Row::Tab(3)), None);
        // Dragging the right half of a pair onto another row normalises to the pair's left page so
        // the whole pair moves cleanly both up and down.
        assert_eq!(
            drop_command(&s, TabId(3), Row::Tab(0)),
            Some(("tab.move", json!({ "id": 2, "to": 0 })))
        );
        assert_eq!(
            drop_command(&s, TabId(3), Row::Tab(3)),
            Some(("tab.move", json!({ "id": 2, "to": 3 })))
        );
        // On [A(1), B(2), L(3), R(4)], dragging the right half R onto plain row B (index 1, above
        // the pair) sends `tab.move {id: L, to: 1}` and lands [A, L, R, B] (not [L, R, A, B]).
        let mut above = Strip {
            tabs: (1..=4).map(|id| web(id, id)).collect(),
            selected: Some(TabId(3)),
            splits: vec![TabPair::new(TabId(3), TabId(4), 500)],
            ..Strip::default()
        };
        assert_eq!(
            drop_command(&above, TabId(4), Row::Tab(1)),
            Some(("tab.move", json!({ "id": 3, "to": 1 })))
        );
        above.move_keeping_pairs(TabId(3), 1);
        let order: Vec<TabId> = above.tabs.iter().map(|t| t.id).collect();
        assert_eq!(order, [TabId(1), TabId(3), TabId(4), TabId(2)]);
    }

    /// Dragging one half of a sidebar pair row onto the other half swaps the pair; dropping a half
    /// on itself does nothing; dropping any other tab onto either half still lands beside the pair.
    #[test]
    fn dragging_one_half_of_a_pair_row_onto_the_other_swaps_the_pair() {
        let s = paired(1, 500);
        let pair = Row::Pair { left: 1, right: 2 };
        assert_eq!(
            pair_half_drop_command(&s, TabId(2), TabId(3), pair),
            Some(("split.swap", json!({ "tab": 3 })))
        );
        assert_eq!(
            pair_half_drop_command(&s, TabId(3), TabId(2), pair),
            Some(("split.swap", json!({ "tab": 2 })))
        );
        assert_eq!(pair_half_drop_command(&s, TabId(2), TabId(2), pair), None);
        assert_eq!(pair_half_drop_command(&s, TabId(3), TabId(3), pair), None);
        // An unrelated tab dropped on either half still lands beside the pair, never inside it.
        assert_eq!(
            pair_half_drop_command(&s, TabId(1), TabId(2), pair),
            Some(("tab.move", json!({ "id": 1, "to": 2 })))
        );
        assert_eq!(
            pair_half_drop_command(&s, TabId(4), TabId(3), pair),
            Some(("tab.move", json!({ "id": 4, "to": 1 })))
        );
    }

    /// Sidebar plain tab row drop zones: top/bottom 25% reorder, middle 50% joins on the left or
    /// right half when `split_view` is on, and always reorders when the flag is off.
    #[test]
    fn sidebar_tab_row_drop_zones_split_in_the_middle_and_reorder_at_the_edges() {
        assert!(close(edge_band_height(36.), 9.));
        assert_eq!(edge_band_height(-5.), 0.);
        assert_eq!(edge_band_height(f32::NAN), 0.);

        // Command mapping: middle band emits `split.join`, edges emit `tab.move`, self is None.
        let s = paired(1, 500);
        assert!(can_join(&s, TabId(1), TabId(4)));
        assert!(!can_join(&s, TabId(4), TabId(4)));
        assert_eq!(
            tab_row_drop_command(
                &s,
                true,
                TabId(1),
                false,
                TabId(4),
                3,
                RowDropZone::JoinLeft
            ),
            Some(("split.join", json!({ "tab": 1, "with": 4, "side": "left" })))
        );
        assert_eq!(
            tab_row_drop_command(
                &s,
                true,
                TabId(1),
                false,
                TabId(4),
                3,
                RowDropZone::JoinRight
            ),
            Some((
                "split.join",
                json!({ "tab": 1, "with": 4, "side": "right" })
            ))
        );
        assert_eq!(
            tab_row_drop_command(
                &s,
                true,
                TabId(1),
                false,
                TabId(4),
                3,
                RowDropZone::ReorderAbove
            ),
            Some(("tab.move", json!({ "id": 1, "to": 3 })))
        );
        assert_eq!(
            tab_row_drop_command(
                &s,
                true,
                TabId(1),
                false,
                TabId(4),
                3,
                RowDropZone::ReorderBelow
            ),
            Some(("tab.move", json!({ "id": 1, "to": 3 })))
        );
        assert_eq!(
            tab_row_drop_command(
                &s,
                false,
                TabId(1),
                false,
                TabId(4),
                3,
                RowDropZone::JoinRight
            ),
            Some(("tab.move", json!({ "id": 1, "to": 3 })))
        );
        assert_eq!(
            tab_row_drop_command(
                &s,
                true,
                TabId(4),
                false,
                TabId(4),
                3,
                RowDropZone::JoinLeft
            ),
            None
        );
        // Dragging a single half of an existing pair (`whole_pair = false`) onto the middle band of
        // a plain tab leaves its old pair and joins; dragging the whole pair row (`whole_pair =
        // true`) onto the middle band keeps the pair intact and reorders.
        assert_eq!(
            tab_row_drop_command(
                &s,
                true,
                TabId(3),
                false,
                TabId(4),
                3,
                RowDropZone::JoinRight
            ),
            Some((
                "split.join",
                json!({ "tab": 3, "with": 4, "side": "right" })
            ))
        );
        assert_eq!(
            tab_row_drop_command(
                &s,
                true,
                TabId(2),
                true,
                TabId(4),
                3,
                RowDropZone::JoinRight
            ),
            Some(("tab.move", json!({ "id": 2, "to": 3 })))
        );
        assert_eq!(
            tab_row_drop_command(
                &s,
                true,
                TabId(3),
                false,
                TabId(4),
                3,
                RowDropZone::ReorderBelow
            ),
            Some(("tab.move", json!({ "id": 2, "to": 3 })))
        );

        // Unjoinable tabs (pinned, internal page, reader, private/normal mix) are never offered a
        // split: `can_join` is false and the middle band falls back to `tab.move`.
        let mut pin = web(10, 10);
        pin.pinned = true;
        let mut internal = Tab::new(TabId(11), Millis(11));
        internal.life = Life::Internal;
        internal.url = SiteUrl::parse("emblem://settings").ok();
        let mut reader = web(12, 12);
        reader.url = SiteUrl::parse("emblem://reader?tab=1").ok();
        let mut priv_tab = web(13, 13);
        priv_tab.private = true;
        let normal = web(14, 14);
        let mixed = Strip {
            tabs: vec![pin, internal, reader, priv_tab, normal],
            selected: Some(TabId(14)),
            ..Strip::default()
        };
        for bad in [TabId(10), TabId(11), TabId(12), TabId(13)] {
            assert!(!can_join(&mixed, bad, TabId(14)), "bad={bad:?}");
            assert!(!can_join(&mixed, TabId(14), bad), "bad={bad:?}");
            assert_eq!(
                tab_row_drop_command(
                    &mixed,
                    true,
                    bad,
                    false,
                    TabId(14),
                    4,
                    RowDropZone::JoinLeft
                ),
                Some(("tab.move", json!({ "id": bad.0, "to": 4 }))),
                "bad={bad:?}"
            );
            let idx = mixed.position(bad).unwrap();
            assert_eq!(
                tab_row_drop_command(
                    &mixed,
                    true,
                    TabId(14),
                    false,
                    bad,
                    idx,
                    RowDropZone::JoinRight
                ),
                Some(("tab.move", json!({ "id": 14, "to": idx }))),
                "bad={bad:?}"
            );
        }
    }
}
