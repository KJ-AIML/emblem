//! The sidebar: the space's name and the tabs, down the left of the window.
//!
//! From the top:
//! - the top row: room for the window's three buttons (empty, and a place to drag the window by),
//!   then, with the `spaces` flag on, the current space's name (13 pt, semibold; with the flag off
//!   the row has no name). The address field and the navigation are not here any more (P6): they
//!   are the toolbar at the top of the page's card (`toolbar`);
//! - the "+ New Tab" row;
//! - the pinned tabs, as tiles in rows of four (at most three rows show; more scroll);
//! - the other tabs, a list that scrolls: a `uniform_list` of rows of one height, so only the rows
//!   in view are built, whatever the tab count (500 tabs cost what 15 do);
//! - the bottom bar (P6, `foot`): one row under the list on every window with the tabs on the left
//!   (the downloads button; with the `spaces` flag on also the space dots and the chevron); fixed in
//!   height (`foot::FOOT_H`), so the list takes what is left and its row maths hold.
//!
//! `split`, `selected_index` and `scroll_step` are the pure part (which tab is a tile, which a row,
//! which row is selected, when the list scrolls to it); `parts` builds the elements of the tabs and
//! `sidebar` puts them together. The sidebar paints no ground of its own: the window's frame
//! gradient (`theme::frame_colours`) shows through it, and the peek's panel paints the same one.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use emblem_domain::{BrowserState, Strip, Tab};
use emblem_primitives::{SpaceId, TabId};
use gpui::{
    AnyElement, App, Bounds, Entity, FontWeight, Hsla, MouseButton, MouseDownEvent,
    NavigationDirection, Pixels, ScrollDelta, ScrollEvent, ScrollHandle, Stateful, TouchPhase,
    UniformListScrollHandle, WeakEntity, Window, canvas, div, prelude::*, px, uniform_list,
};
use serde_json::json;

use crate::agent_session;
use crate::app::Browser;
use crate::ui::icons::{Icon, icon};
use crate::ui::layout::{Chrome, Rect, SIDEBAR_W, TOOLBAR_H};
use crate::ui::mark;
use crate::ui::space_motion::{Phase, Pose, Took, Way};
use crate::ui::split_view::{self, Row};
use crate::ui::tab_row::{
    CONTENT_GAP, IconImages, Look, PILL_R, PIN_H, PairPlace, Place, SIDE_PAD_X, SIDE_ROW_H,
    guard_hook, pair_tab, run, tab, tints,
};
use crate::ui::theme::Theme;
use crate::ui::window::{WindowView, drag_area};

/// Pinned tabs per row of tiles.
pub const PIN_COLUMNS: usize = 4;
/// The gap between rows of pinned tiles, and the padding above them.
const PIN_GAP: f32 = 6.;
const PIN_TOP: f32 = 8.;
/// The pin block shows this many rows of tiles; more scroll inside it, so a hundred pins cannot
/// squeeze the list to nothing or push "New tab" out of the window.
pub const PIN_ROWS_SHOWN: f32 = 3.;
/// The tallest the pin block gets: its rows, the gaps between them and the padding above.
pub const PINS_MAX_H: f32 = PIN_ROWS_SHOWN * PIN_H + (PIN_ROWS_SHOWN - 1.) * PIN_GAP + PIN_TOP;
/// The gap under each list row; a list row and its gap are one item of the `uniform_list`.
pub const ROW_GAP: f32 = 2.;
/// What one list item takes: the row and the gap under it.
pub const ROW_PITCH: f32 = SIDE_ROW_H + ROW_GAP;
/// The height of the top row where the lights have no room (full screen): the toolbar's own height,
/// so the space's name stays level with the toolbar's buttons.
pub const TOP_ROW_H: f32 = TOOLBAR_H;
/// The padding above the "+ New Tab" row, under the top row. The reference's row sits about 51
/// points under the lights' centre (`TRAFFIC_ROW_H / 2`): the top row, this, and half a row.
const NEW_TAB_PAD_T: f32 = 14.;
/// The padding above the list, under the "+ New Tab" row (or the pins): the rows' own gap does the
/// rest. With a 36-point row it makes the reference's 40-point step from the "+ New Tab" row's
/// centre to the first tab's.
const LIST_PAD_T: f32 = 4.;
/// The room at each side of the rows, the pins and the "+ New Tab" row: the reference's pill is
/// about 6 points from the sidebar's edges.
const LIST_INSET_X: f32 = 6.;
/// The space name's size, in points.
const LABEL_SIZE: f32 = 13.;

/// The top row's size: the lights' room (`Plan::traffic_room`) when there is one, else the row of
/// the name alone (full screen: an open sidebar there has no empty band where the lights are not).
pub fn traffic_row_size(room: Option<Rect>) -> (f32, f32) {
    room.map_or((0., TOP_ROW_H), |r| (r.w.max(0.), r.h.max(TOP_ROW_H)))
}

/// Top-row metrics `(lights_room_w, row_h, new_tab_pad_t)` for `chrome`: the Mac's row has the
/// lights' room (or the toolbar's height in full screen) and its own padding, with the space's name
/// as plain text or as the header button after the lights; Windows' row is the App Menu header
/// (`D-01`, `B-05`).
pub fn top_row_metrics(chrome: Chrome, room: Option<Rect>) -> (f32, f32, f32) {
    match chrome {
        Chrome::Windows => (
            0.,
            crate::ui::win_menu::HEADER_ROW_H,
            crate::ui::win_menu::WIN_NEW_TAB_PAD_T,
        ),
        Chrome::Mac => {
            let (room_w, row_h) = traffic_row_size(room);
            (room_w, row_h, NEW_TAB_PAD_T)
        }
    }
}

/// The name of the Space being left, while the sidebar changes Space (`space_motion`): the button
/// shows it going out as the new name comes in. `t` is `0` for all the old name, `1` for all the
/// new; `way` is the side the new one comes from; `roll` rolls the names up or down (Fade) and
/// not sideways (Slide, Follow).
#[derive(Debug, Clone)]
pub struct NameSwap {
    pub old: String,
    pub t: f32,
    pub way: Way,
    pub roll: bool,
}

/// How far, in points, a name travels while it swaps: sideways, or up and down.
const NAME_SLIDE: f32 = 18.;
const NAME_ROLL: f32 = 9.;
/// The room the swapping names have, which clips them.
const NAME_BOX_H: f32 = 20.;

fn name_text(text: String, theme: Theme) -> gpui::Div {
    div()
        .min_w(px(0.))
        .truncate()
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.ink)
        .child(text)
}

/// The name in the button: plain, or the old one leaving and the new one arriving.
fn name_element(label: &str, swap: Option<NameSwap>, theme: Theme) -> AnyElement {
    let Some(swap) = swap else {
        return name_text(label.to_owned(), theme).into_any_element();
    };
    let side = swap.way.sign();
    let t = swap.t.clamp(0., 1.);
    // Where each name is: the new one is `1 - t` of the travel from where it comes in, the old one
    // `t` of the way to where it goes.
    let (new_dx, new_dy, old_dx, old_dy) = if swap.roll {
        (0., (1. - t) * NAME_ROLL * side, 0., -t * NAME_ROLL * side)
    } else {
        ((1. - t) * NAME_SLIDE * side, 0., -t * NAME_SLIDE * side, 0.)
    };
    div()
        .relative()
        .flex()
        .items_center()
        .min_w(px(0.))
        .h(px(NAME_BOX_H))
        .overflow_hidden()
        .child(
            div()
                .absolute()
                .top(px(old_dy))
                .left(px(old_dx))
                .h_full()
                .flex()
                .items_center()
                .opacity(1. - t)
                .child(name_text(swap.old, theme)),
        )
        .child(
            div()
                .relative()
                .top(px(new_dy))
                .left(px(new_dx))
                .opacity(t)
                .child(name_text(label.to_owned(), theme)),
        )
        .into_any_element()
}

/// The sidebar's top-row button: the Peel mark, a name and a chevron. It opens the App Menu
/// (`win_menu`) on both OSes, one look and one menu (`D-01`). `bounds`, when given, is set to where
/// the button was drawn last frame, for the menu that hangs under it.
///
/// `swap`, when given, has the name of the Space being left go out as the new name comes in
/// (while the sidebar changes Space).
pub fn header_button_swapping(
    id: &'static str,
    label: &str,
    swap: Option<NameSwap>,
    open: bool,
    theme: Theme,
    bounds: Option<Rc<Cell<Bounds<Pixels>>>>,
    on_press: impl Fn(&mut Window, &mut App) + 'static,
) -> AnyElement {
    let pills = tints(Look::Side, theme);
    let dim = Hsla::from(theme.ink_dim);
    div()
        .id(id)
        .flex()
        .items_center()
        .gap(px(6.))
        .h(px(28.))
        .min_w(px(0.))
        .max_w(px(164.))
        .px(px(8.))
        .rounded(px(7.))
        .when(open, |d| d.bg(pills.selected))
        .when(!open, |d| d.hover(|s| s.bg(pills.hover)))
        .on_mouse_down(
            MouseButton::Left,
            guard_hook(move |_: &MouseDownEvent, window, cx| on_press(window, cx)),
        )
        .child(mark::mark(px(16.), theme.dark))
        .child(name_element(label, swap, theme))
        .child(icon(Icon::ChevronDown, px(12.), dim))
        .children(bounds.map(|cell| {
            // It only measures the button, for the menu's anchor; it draws nothing.
            canvas(move |b, _, _| cell.set(b), |_, (), _, _| {})
                .absolute()
                .top_0()
                .left_0()
                .size_full()
        }))
        .into_any_element()
}

/// The name the top row shows: the current space's, with the `spaces` flag on; nothing with it off
/// (the one implicit space has no name to show).
pub fn top_label(state: &BrowserState) -> Option<&str> {
    state
        .settings
        .flags
        .spaces
        .then(|| state.spaces.current_space().name.as_str())
        .filter(|name| !name.is_empty())
}

/// What a sidebar is given when it is asked for a width that is no number: the default width.
const FALLBACK_WIDTH: f32 = SIDEBAR_W;

/// The strip as the sidebar shows it: positions in the whole strip (`tab.move` takes positions of
/// the whole strip), and the row or tile is drawn from the tab at that position.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Split {
    /// The pinned tabs, in rows of `PIN_COLUMNS` (the last row may be shorter).
    pub pin_rows: Vec<Vec<usize>>,
    /// The other tabs, in the strip's order: one row each, but a pair is one row of its two pages
    /// while split view is on (#28; a pair is never pinned).
    pub list: Vec<Row>,
}

/// Which tabs are tiles and which are list rows; the order of the strip is kept in both. With
/// `split_on` (the `split_view` flag), a pair is one row.
pub fn split(strip: &Strip, split_on: bool) -> Split {
    let mut pins: Vec<usize> = Vec::new();
    let mut list: Vec<usize> = Vec::new();
    for (index, t) in strip.tabs.iter().enumerate() {
        if t.pinned {
            pins.push(index);
        } else {
            list.push(index);
        }
    }
    Split {
        pin_rows: pins.chunks(PIN_COLUMNS).map(<[usize]>::to_vec).collect(),
        list: split_view::rows(strip, split_on, &list),
    }
}

/// The position of the selected tab's row among the list rows (the pinned tabs are not counted; a
/// pair is one row with `split_on`), for scrolling it into view. `None` for a pinned tab, for no
/// selection, and for an empty strip.
pub fn selected_index(strip: &Strip, split_on: bool) -> Option<usize> {
    let at = strip.position(strip.selected?)?;
    split(strip, split_on).list.iter().position(|r| r.holds(at))
}

/// What decides whether the list scrolls to the selected tab: which tab is selected and how many
/// there are. A frame where neither changed scrolls nothing (the person's own scrolling stays).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollKey {
    selected: Option<TabId>,
    count: usize,
}

/// The row to scroll into view on this frame, and the key to remember for the next: a row only
/// when the selected tab or the tab count differs from `last` (`None` the first time means "now").
pub fn scroll_step(
    last: Option<ScrollKey>,
    strip: &Strip,
    split_on: bool,
) -> (ScrollKey, Option<usize>) {
    let key = ScrollKey {
        selected: strip.selected,
        count: strip.tabs.len(),
    };
    let row = if last == Some(key) {
        None
    } else {
        selected_index(strip, split_on)
    };
    (key, row)
}

/// The row of the pin block to scroll into view on this frame: the one that holds the selected tab
/// when it is a pin, and only when the selection or the tab count changed (as `scroll_step`). The
/// block shows three rows and scrolls inside itself, so a selected pin in a hidden row would be
/// nowhere on screen otherwise.
pub fn pin_row_to_scroll(last: Option<ScrollKey>, strip: &Strip) -> Option<usize> {
    let key = ScrollKey {
        selected: strip.selected,
        count: strip.tabs.len(),
    };
    if last == Some(key) {
        return None;
    }
    let selected = strip.selected?;
    strip
        .tabs
        .iter()
        .filter(|t| t.pinned)
        .position(|t| t.id == selected)
        .map(|n| n / PIN_COLUMNS)
}

/// Where the tabs shown aside go (`Aside`): after the current space's (the Agent Space's tabs,
/// while the person is in their own space), or before them (the person's own, while they are in
/// the Agent Space). The "Agent" heading is always just above the Agent Space's tabs, so the
/// person's tabs come first and the agent's after, whichever is current.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AsidePlace {
    After,
    Before,
}

/// What the sidebar (and the top strip) draws of the space shown aside while the `spaces` flag is
/// off (`BrowserState::agent_aside`, MCP 3e follow-up): the Agent Space's tabs under "Agent"
/// after the person's, so an agent never works in a tab the person can't see and Stop (ADR-010
/// decision 3). Only the Agent Space is ever shown this way.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Aside {
    /// The space whose tabs these are (the Agent Space, or the first space while the person is in
    /// the Agent Space).
    pub space: SpaceId,
    /// The heading over the Agent Space's tabs: its icon and name ("Agent"; the person may
    /// have renamed it).
    pub heading: String,
    /// The agent's mark is drawn before the heading (the space has the icon Emblem gave it).
    pub marked: bool,
    /// The tabs, in their strip's order (its pins first, drawn as rows here), one row each.
    pub tabs: Vec<TabId>,
    pub place: AsidePlace,
}

/// The aside part of the sidebar for `state`, if any (see `Aside`). With the flag on, with no Agent
/// Space, or with an Agent Space holding no tab while the person is in their own space: none.
pub fn aside(state: &BrowserState) -> Option<Aside> {
    let at = state.agent_aside()?;
    let agent = state.spaces.get(at.agent)?;
    Some(Aside {
        space: at.aside,
        heading: agent_session::space_words(agent),
        marked: agent_session::has_agent_mark(agent),
        tabs: state
            .parked
            .get(&at.aside)
            .map(|strip| strip.tabs.iter().map(|t| t.id).collect())
            .unwrap_or_default(),
        place: if at.in_agent_space() {
            AsidePlace::Before
        } else {
            AsidePlace::After
        },
    })
}

/// How tall the live list is laid out (`rows`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListFit {
    /// It takes all the height left (the foot stays at the bottom), as it always did.
    Fill,
    /// As tall as its rows, and shorter (it scrolls) when they don't fit: the Agent Space's tabs
    /// follow right under it (`AsidePlace::After`), and a spacer after them keeps the foot down.
    /// Filling would push "Agent" to the bottom of the sidebar, far from the person's tabs,
    /// while in the Agent Space it sits right under them.
    Content,
}

/// How the live list is laid out with the tabs shown aside at `place`: as tall as its rows when
/// the agent's tabs come after it, so "Agent" is directly under the person's tabs in both views.
pub fn list_fit(place: Option<AsidePlace>) -> ListFit {
    match place {
        Some(AsidePlace::After) => ListFit::Content,
        Some(AsidePlace::Before) | None => ListFit::Fill,
    }
}

/// The height of a live list of `rows` rows laid out as `ListFit::Content`: its top padding and its
/// rows, no bottom padding (the heading's own top padding is the gap).
pub fn list_content_height(rows: usize) -> f32 {
    let rows = u16::try_from(rows).unwrap_or(u16::MAX);
    LIST_PAD_T + f32::from(rows) * ROW_PITCH
}

/// The rows of tabs shown aside the sidebar shows at once; more scroll inside their block.
pub const ASIDE_ROWS_SHOWN: f32 = 6.;

/// A width the layout can use.
fn usable_width(width: f32) -> f32 {
    if width.is_finite() {
        width.max(1.)
    } else {
        FALLBACK_WIDTH
    }
}

/// Which space-switching command a mouse Back/Forward side button (Mouse 4 / Mouse 5) on the
/// sidebar runs while `spaces` is enabled (R6: `None` while the flag is off).
pub fn space_nav_command(
    direction: NavigationDirection,
    spaces_enabled: bool,
) -> Option<&'static str> {
    if !spaces_enabled {
        return None;
    }
    match direction {
        NavigationDirection::Back => Some("space.prev"),
        NavigationDirection::Forward => Some("space.next"),
    }
}

/// How far (in points) the fingers travel sideways before a swipe on the sidebar changes the Space.
const SWIPE_DISTANCE: f32 = 60.;
/// A swipe is over when no scroll event has come for this long (a trackpad's momentum keeps them
/// coming for a second or so after the fingers lift, so one swipe is one change).
const SWIPE_GAP: Duration = Duration::from_millis(150);
/// What one notch of a mouse's horizontal wheel counts for, in points: two notches make a swipe.
const WHEEL_NOTCH: f32 = 30.;

/// A scroll event as points (`dx`, `dy`) and whether it is a trackpad's (precise) and not a wheel's.
fn scroll_points(e: &ScrollEvent) -> ((f32, f32), bool) {
    match e.delta {
        ScrollDelta::Pixels(p) => ((f32::from(p.x), f32::from(p.y)), true),
        ScrollDelta::Lines(l) => ((l.x * WHEEL_NOTCH, l.y * WHEEL_NOTCH), false),
    }
}

/// GPUI's touch phase as the motion model reads it.
fn phase_of(phase: TouchPhase) -> Phase {
    match phase {
        TouchPhase::Started => Phase::Started,
        TouchPhase::Moved => Phase::Moved,
        TouchPhase::Ended => Phase::Ended,
        TouchPhase::Cancelled => Phase::Cancelled,
    }
}

/// The way a Back or Forward side button, or a swipe's direction, goes: the Space before, or after.
fn way_of(direction: NavigationDirection) -> Way {
    match direction {
        NavigationDirection::Back => Way::Prev,
        NavigationDirection::Forward => Way::Next,
    }
}

/// A two-finger swipe sideways on the sidebar (a trackpad's, or a horizontal wheel): the Space
/// before it (the content moves right) or after it (the content moves left). It acts once per
/// swipe, and only when the fingers went more sideways than up or down, so the tab list still
/// scrolls. The page's own swipe (back and forward) is the page's: this is the sidebar's only.
#[derive(Debug, Default)]
pub struct Swipe {
    dx: f32,
    dy: f32,
    last: Option<Instant>,
    /// This swipe has acted (or has turned out to be a vertical scroll): the rest of it is ignored.
    spent: bool,
}

impl Swipe {
    /// Takes one scroll event (`dx`, `dy` in points, `started` when the fingers just touched down)
    /// at `now`; says which way to go when the swipe has gone far enough.
    pub fn feed(
        &mut self,
        now: Instant,
        dx: f32,
        dy: f32,
        started: bool,
    ) -> Option<NavigationDirection> {
        let fresh = started
            || self
                .last
                .is_none_or(|at| now.saturating_duration_since(at) > SWIPE_GAP);
        self.last = Some(now);
        if fresh {
            *self = Swipe {
                last: Some(now),
                ..Swipe::default()
            };
        }
        if self.spent {
            return None;
        }
        self.dx += dx;
        self.dy += dy;
        if self.dy.abs() >= SWIPE_DISTANCE && self.dy.abs() > self.dx.abs() {
            self.spent = true;
            return None;
        }
        if self.dx.abs() >= SWIPE_DISTANCE && self.dx.abs() >= 2. * self.dy.abs() {
            self.spent = true;
            return Some(if self.dx > 0. {
                NavigationDirection::Back
            } else {
                NavigationDirection::Forward
            });
        }
        None
    }

    /// The same for a GPUI scroll event: a trackpad's deltas are in points, a wheel's in notches.
    pub fn feed_event(&mut self, now: Instant, e: &ScrollEvent) -> Option<NavigationDirection> {
        let ((dx, dy), _) = scroll_points(e);
        self.feed(now, dx, dy, e.touch_phase == TouchPhase::Started)
    }
}

thread_local! {
    /// The swipe under way on a sidebar: one pointer, so one gesture at a time, in the main window's
    /// sidebar or in the peek's.
    static SWIPE: RefCell<Swipe> = RefCell::new(Swipe::default());
}

/// The elements of the tabs and of the "+ New Tab" row, for the state as it is now.
pub struct Parts {
    /// The top row's header button, which opens the App Menu (`D-01`): on Windows it replaces the
    /// lights' room, on the Mac it follows the lights. `None` (the peek panel): the space's name is
    /// plain text, or absent with the `spaces` flag off.
    pub header: Option<AnyElement>,
    /// One element per row of pinned tiles.
    pub pins: Vec<AnyElement>,
    /// The list of the other tabs: the rows in view only.
    pub list: AnyElement,
    pub new_tab: AnyElement,
    /// The bottom bar (`foot`): the row under the list, `None` while there is none (the tabs are
    /// across the top; with the `spaces` flag off it is the downloads button alone, not nothing).
    /// `parts()` leaves it empty; the window and the peek's panel set it from `foot::part`.
    pub foot: Option<AnyElement>,
    /// The pin block's scroll state (it shows three rows).
    pub pin_scroll: ScrollHandle,
    /// The sidebar changing Space (`space_motion`): the pose and the other Space's tabs. `None`
    /// at rest, and then the pins and the list are the sidebar's own children as ever.
    pub motion: Option<Layers>,
    /// The tabs shown aside while the `spaces` flag is off (`aside`), with their heading.
    pub aside: Option<AsidePart>,
    /// Browser and window handles used by sidebar-wide navigation buttons (Mouse 4 / Mouse 5).
    browser: Entity<Browser>,
    root: WeakEntity<WindowView>,
}

/// The elements of the tabs shown aside (`Aside`): the "Agent" heading and the block of rows.
pub struct AsidePart {
    pub place: AsidePlace,
    pub heading: AnyElement,
    pub rows: AnyElement,
}

/// What a sidebar draws while it changes Space.
pub struct Layers {
    pub pose: Pose,
    /// The tabs of the Space that is not the live one, drawn by `other_layer`.
    pub other: AnyElement,
}

/// A part of the traffic row that moves the window (`drag_area`), or a plain one where the sidebar
/// is not in the window it would move.
fn grab(drags: bool) -> gpui::Div {
    if drags { drag_area() } else { div() }
}

/// The sidebar's tabs. `icons` keeps the site icons' images between redraws (shared with the list's
/// row builder, which runs when the list is laid out); `scroll` is the list's scroll handle, which
/// the window keeps and scrolls (`scroll_step`).
pub fn parts(
    state: &BrowserState,
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    icons: &Rc<RefCell<IconImages>>,
    scroll: &UniformListScrollHandle,
    pin_scroll: &ScrollHandle,
) -> Parts {
    icons.borrow_mut().prune(state);
    let Split { pin_rows, list } = split(&state.strip, state.settings.flags.split_view);
    let selected = state.strip.selected;
    let shown_aside = aside(state);
    let fit = list_fit(shown_aside.as_ref().map(|a| a.place));
    let pins = pin_rows
        .iter()
        .map(|row| {
            let tiles: Vec<AnyElement> = row
                .iter()
                .filter_map(|&index| {
                    let t = state.strip.tabs.get(index)?;
                    let at = Place {
                        index,
                        selected: selected == Some(t.id),
                        look: Look::Pin,
                        split_drop: false,
                        aside: false,
                    };
                    let icon = icons.borrow_mut().of(state, t);
                    Some(tab(t, at, theme, icon, browser, root))
                })
                .collect();
            // A short row keeps the width of a tile: the gaps are the same as in a full one.
            let blanks = PIN_COLUMNS.saturating_sub(tiles.len());
            div()
                .flex()
                .gap(px(PIN_GAP))
                .w_full()
                .children(tiles)
                .children((0..blanks).map(|_| div().flex_1().min_w(px(0.))))
                .into_any_element()
        })
        .collect();
    Parts {
        header: None,
        pins,
        list: rows(list, fit, theme, browser, root, icons, scroll),
        new_tab: new_tab_row(theme, browser, root),
        foot: None,
        pin_scroll: pin_scroll.clone(),
        motion: None,
        aside: shown_aside.map(|a| aside_part(state, &a, theme, browser, root, icons)),
        browser: browser.clone(),
        root: root.clone(),
    }
}

/// The heading over the Agent Space's tabs ("Agent"), small and dim, where a row's title starts.
pub fn aside_heading(text: &str, marked: bool, theme: Theme) -> gpui::Div {
    div()
        .flex()
        .flex_none()
        .items_center()
        .w_full()
        .min_w(px(0.))
        .px(px(LIST_INSET_X + SIDE_PAD_X + 1.))
        .pt(px(8.))
        .pb(px(2.))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme.ink_dim)
        .gap(px(6.))
        .children(marked.then(|| mark::agent_mark(px(14.), theme.dark)))
        .child(div().min_w(px(0.)).truncate().child(text.to_owned()))
}

/// The heading and the rows of the tabs shown aside. Each is drawn as a list row (a pin too: the
/// block is short), clicked and closed as any (`tab.select`, `tab.close`: from the window the
/// engine enters its space with that tab on screen, or closes it there), never dragged
/// (`Place::aside`). The block shows `ASIDE_ROWS_SHOWN` rows and scrolls inside itself.
fn aside_part(
    state: &BrowserState,
    aside: &Aside,
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    icons: &Rc<RefCell<IconImages>>,
) -> AsidePart {
    let strip = state.parked.get(&aside.space);
    let rows: Vec<AnyElement> = aside
        .tabs
        .iter()
        .enumerate()
        .filter_map(|(index, id)| {
            let t = strip?.get(*id)?;
            let row = Tab {
                pinned: false,
                ..t.clone()
            };
            let at = Place {
                index,
                selected: false,
                look: Look::Side,
                split_drop: false,
                aside: true,
            };
            let icon = icons.borrow_mut().of(state, t);
            Some(
                div()
                    .w_full()
                    .h(px(ROW_PITCH))
                    .pb(px(ROW_GAP))
                    .child(tab(&row, at, theme, icon, browser, root))
                    .into_any_element(),
            )
        })
        .collect();
    AsidePart {
        place: aside.place,
        heading: aside_heading(&aside.heading, aside.marked, theme).into_any_element(),
        rows: div()
            .id("aside-tabs")
            .flex()
            .flex_col()
            .flex_none()
            .w_full()
            .max_h(px(ASIDE_ROWS_SHOWN * ROW_PITCH + LIST_PAD_T))
            .overflow_y_scroll()
            .px(px(LIST_INSET_X))
            .pt(px(LIST_PAD_T))
            .children(rows)
            .into_any_element(),
    }
}

/// The most rows of a Space's tabs `other_layer` draws: the sidebar shows a few dozen at most.
const OTHER_ROWS_MAX: usize = 60;
/// The most rows of pinned tiles it draws: the three the live block shows (`PIN_ROWS_SHOWN`).
const OTHER_PIN_ROWS_MAX: usize = 3;

/// The pins and the list of the Space `space`, which is parked, as the live sidebar would draw them
/// but still: the tabs the sidebar slides in or out while it changes Space. A Space with no parked
/// strip (it has no tabs) is an empty layer. The tabs here are only to look at: the window puts
/// a cover over the layer, so nothing in it takes a press (scrolls pass to the sidebar's swipe).
pub fn other_layer(
    state: &BrowserState,
    space: SpaceId,
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    icons: &Rc<RefCell<IconImages>>,
) -> AnyElement {
    let empty = Strip::default();
    let strip = state.parked.get(&space).unwrap_or(&empty);
    let Split { pin_rows, list } = split(strip, state.settings.flags.split_view);
    let selected = strip.selected;
    let tile_rows: Vec<AnyElement> = pin_rows
        .iter()
        .take(OTHER_PIN_ROWS_MAX)
        .map(|row| {
            let tiles: Vec<AnyElement> = row
                .iter()
                .filter_map(|&index| {
                    let t = strip.tabs.get(index)?;
                    let at = Place {
                        index,
                        selected: selected == Some(t.id),
                        look: Look::Pin,
                        split_drop: false,
                        aside: false,
                    };
                    let icon = icons.borrow_mut().of(state, t);
                    Some(tab(t, at, theme, icon, browser, root))
                })
                .collect();
            let blanks = PIN_COLUMNS.saturating_sub(tiles.len());
            div()
                .flex()
                .gap(px(PIN_GAP))
                .w_full()
                .children(tiles)
                .children((0..blanks).map(|_| div().flex_1().min_w(px(0.))))
                .into_any_element()
        })
        .collect();
    let rows: Vec<AnyElement> = list
        .iter()
        .take(OTHER_ROWS_MAX)
        .filter_map(|&row| {
            Some(
                div()
                    .w_full()
                    .h(px(ROW_PITCH))
                    .pb(px(ROW_GAP))
                    .child(list_row(
                        (state, strip),
                        row,
                        false,
                        theme,
                        browser,
                        root,
                        icons,
                    )?)
                    .into_any_element(),
            )
        })
        .collect();
    div()
        .flex()
        .flex_col()
        .size_full()
        .children((!tile_rows.is_empty()).then(|| {
            div()
                .flex()
                .flex_col()
                .flex_none()
                .gap(px(PIN_GAP))
                .w_full()
                .max_h(px(PINS_MAX_H))
                .overflow_hidden()
                .px(px(LIST_INSET_X))
                .pt(px(PIN_TOP))
                .children(tile_rows)
        }))
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h(px(0.))
                .w_full()
                .overflow_hidden()
                .px(px(LIST_INSET_X))
                .pt(px(LIST_PAD_T))
                .children(rows),
        )
        .into_any_element()
}

/// One row of a list of `strip` (the live one, or a parked Space's): a tab, or a pair drawn as one
/// (#28). `None` for a position the strip no longer has.
fn list_row(
    (state, strip): (&BrowserState, &Strip),
    row: Row,
    dragging: bool,
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    icons: &Rc<RefCell<IconImages>>,
) -> Option<AnyElement> {
    let selected = strip.selected;
    match row {
        Row::Tab(index) => {
            let t = strip.tabs.get(index)?;
            let at = Place {
                index,
                selected: selected == Some(t.id),
                look: Look::Side,
                split_drop: state.settings.flags.split_view && !t.pinned && dragging,
                aside: false,
            };
            let icon = icons.borrow_mut().of(state, t);
            Some(tab(t, at, theme, icon, browser, root))
        }
        Row::Pair { left, right } => {
            let (l, r) = (strip.tabs.get(left)?, strip.tabs.get(right)?);
            let at = PairPlace {
                left,
                right,
                selected: selected.is_some_and(|s| s == l.id || s == r.id),
                look: Look::Side,
                axis: strip
                    .pair_of(l.id)
                    .map_or(emblem_domain::tabs::SplitAxis::Columns, |p| p.axis),
            };
            let favicons = {
                let mut icons = icons.borrow_mut();
                (icons.of(state, l), icons.of(state, r))
            };
            Some(pair_tab((l, r), at, theme, favicons, browser, root))
        }
    }
}

/// The list of the unpinned tabs: one item per tab (`ROW_PITCH` high), built only while in view.
/// The builder reads the strip again when the list is laid out, so what is drawn is what the state
/// holds then; `list` is the strip positions of the rows (`split`).
fn rows(
    list: Vec<Row>,
    fit: ListFit,
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
    icons: &Rc<RefCell<IconImages>>,
    scroll: &UniformListScrollHandle,
) -> AnyElement {
    let (browser, root, icons) = (browser.clone(), root.clone(), icons.clone());
    let count = list.len();
    uniform_list("tab-list", count, move |range, _, cx| {
        let state = browser.read(cx).state();
        let dragging = crate::ui::tab_row::has_active_drag(cx);
        range
            .filter_map(|row| {
                let row = *list.get(row)?;
                let element = list_row(
                    (state, &state.strip),
                    row,
                    dragging,
                    theme,
                    &browser,
                    &root,
                    &icons,
                )?;
                Some(
                    div()
                        .w_full()
                        .h(px(ROW_PITCH))
                        .pb(px(ROW_GAP))
                        .child(element),
                )
            })
            .collect::<Vec<_>>()
    })
    .track_scroll(scroll)
    .min_h(px(0.))
    .w_full()
    .px(px(LIST_INSET_X))
    .pt(px(LIST_PAD_T))
    .map(|list| match fit {
        ListFit::Fill => list.flex_1().pb(px(8.)),
        // As tall as its rows, shrinking (and scrolling) when they don't fit.
        ListFit::Content => list
            .flex_none()
            .flex_shrink(1.)
            .h(px(list_content_height(count))),
    })
    .into_any_element()
}

/// The "+ New Tab" row: the plus and its label, muted, the sidebar's whole width.
fn new_tab_row(
    theme: Theme,
    browser: &Entity<Browser>,
    root: &WeakEntity<WindowView>,
) -> AnyElement {
    let (browser, root) = (browser.clone(), root.clone());
    div()
        .id("new-tab")
        .flex()
        .items_center()
        .gap(px(CONTENT_GAP))
        .w_full()
        .h(px(SIDE_ROW_H))
        // The same inside as a tab row (its ring's point and its padding), so the plus lies where
        // a tab's icon does and "New Tab" where a tab's title does.
        .px(px(SIDE_PAD_X + 1.))
        .rounded(px(PILL_R))
        .text_size(px(LABEL_SIZE))
        .text_color(theme.ink_dim)
        .hover(|s| s.bg(tints(Look::Side, theme).hover))
        .on_mouse_down(
            MouseButton::Left,
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                run(&browser, &root, "tab.new", json!({}), window, cx);
            }),
        )
        .child(
            div()
                .flex()
                .flex_none()
                .items_center()
                .justify_center()
                .size(px(16.))
                .child(icon(Icon::Plus, px(16.), theme.ink_dim.into())),
        )
        .child("New Tab")
        .into_any_element()
}

/// How a sidebar sits where it is drawn: its width, where the window's buttons are
/// (`Plan::traffic_room`: the first row has their room, or none in full screen), whether its top row
/// moves the window (the main window's does; the peek's panel is a child window and cannot), the
/// radius of its bottom-left corner (the peek's panel lies over the window's own rounded corner) and
/// whether it has a top row at all (the peek's panel hangs under the toolbar, which is the window's).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Frame {
    pub width: f32,
    /// Whose window chrome the top row is laid out for (`Chrome::current()`).
    pub chrome: Chrome,
    pub traffic_room: Option<Rect>,
    pub drags: bool,
    pub corner: f32,
    pub top_row: bool,
}

/// The sidebar, as high as its parent.
///
/// `parts` are the tabs and the "+ New Tab" row (`parts()`). The top row carries the space's name
/// (`top_label`).
pub fn sidebar(state: &BrowserState, theme: Theme, parts: Parts, frame: Frame) -> AnyElement {
    let Parts {
        header,
        pins,
        list,
        new_tab,
        foot,
        pin_scroll,
        motion,
        aside,
        browser,
        root,
    } = parts;
    let Frame {
        width,
        chrome,
        traffic_room,
        drags,
        corner,
        top_row,
    } = frame;
    let (room_w, row_h, new_tab_pad_t) = top_row_metrics(chrome, traffic_room);
    let top = top_row.then(|| {
        let header = match (chrome, header) {
            (Chrome::Windows, Some(header_btn)) => {
                return div()
                    .flex()
                    .flex_none()
                    .items_center()
                    .w_full()
                    .h(px(row_h))
                    .pl(px(LIST_INSET_X))
                    .pr(px(8.))
                    .child(header_btn)
                    .child(grab(drags).flex_1().h_full())
                    .into_any_element();
            }
            (_, header) => header,
        };
        // The Mac's row: the room of the lights, then the header button that opens the App Menu
        // when the window gave one (`Parts::header`; a sibling of the areas that move the window,
        // so its press is its own), the space's name as plain text otherwise (the peek panel).
        let row = div()
            .flex()
            .flex_none()
            .items_center()
            .w_full()
            .h(px(row_h))
            // The window moves by what is left empty here: the room of its buttons, and the rest of
            // the row around the name.
            .child(grab(drags).flex_none().w(px(room_w)).h_full());
        match header {
            Some(button) => row
                .child(div().flex().min_w(px(0.)).pl(px(4.)).child(button))
                .child(grab(drags).flex_1().h_full())
                .into_any_element(),
            None => row
                .child(
                    grab(drags)
                        .flex()
                        .flex_1()
                        .items_center()
                        .min_w(px(0.))
                        .h_full()
                        .pl(px(4.))
                        .pr(px(8.))
                        .children(top_label(state).map(|name| {
                            div()
                                .min_w(px(0.))
                                .truncate()
                                .text_size(px(LABEL_SIZE))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.ink)
                                .child(name.to_owned())
                        })),
                )
                .into_any_element(),
        }
    });
    let pins = (!pins.is_empty()).then(|| {
        div()
            .id("pins")
            .flex()
            .flex_col()
            .flex_none()
            .gap(px(PIN_GAP))
            .w_full()
            .max_h(px(PINS_MAX_H))
            .overflow_y_scroll()
            .track_scroll(&pin_scroll)
            .px(px(LIST_INSET_X))
            .pt(px(PIN_TOP))
            .children(pins)
    });
    let new_tab = div()
        .flex()
        .flex_none()
        .w_full()
        .px(px(LIST_INSET_X))
        .pt(px(new_tab_pad_t))
        .h(px(new_tab_pad_t + SIDE_ROW_H))
        .child(new_tab);
    let browser_back = browser.clone();
    let root_back = root.clone();
    let browser_swipe = browser.clone();
    let root_swipe = root.clone();
    let swipe_width = usable_width(width);
    let browser_fwd = browser;
    let root_fwd = root;
    // The foot has a height of its own; the list takes what is left, so the row maths above hold
    // whether there is a foot or not.
    div()
        .id("sidebar")
        .flex()
        .flex_col()
        .flex_none()
        .overflow_hidden()
        .w(px(usable_width(width)))
        .h_full()
        .rounded_bl(px(corner))
        .text_size(px(12.))
        .text_color(theme.ink)
        .on_mouse_down(
            MouseButton::Navigate(NavigationDirection::Back),
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                let spaces_on = browser_back.read(cx).state().settings.flags.spaces;
                if let Some(cmd) = space_nav_command(NavigationDirection::Back, spaces_on) {
                    cx.stop_propagation();
                    let _ = root_back.update(cx, |view, _| view.hint_space_way(Way::Prev));
                    run(&browser_back, &root_back, cmd, json!({}), window, cx);
                }
            }),
        )
        .on_mouse_down(
            MouseButton::Navigate(NavigationDirection::Forward),
            guard_hook(move |_: &MouseDownEvent, window, cx| {
                let spaces_on = browser_fwd.read(cx).state().settings.flags.spaces;
                if let Some(cmd) = space_nav_command(NavigationDirection::Forward, spaces_on) {
                    cx.stop_propagation();
                    let _ = root_fwd.update(cx, |view, _| view.hint_space_way(Way::Next));
                    run(&browser_fwd, &root_fwd, cmd, json!({}), window, cx);
                }
            }),
        )
        // A two-finger swipe sideways changes the Space (not the page's back and forward: the page
        // is not under this element). Vertical scrolls pass on to the list.
        .on_scroll(guard_hook(move |e: &ScrollEvent, window, cx| {
            if !browser_swipe.read(cx).state().settings.flags.spaces {
                return;
            }
            // Follow: the list moves with the fingers, and the window reads the swipe
            // (`WindowView::space_scroll`). The other motions read it below.
            let (delta, precise) = scroll_points(e);
            let phase = phase_of(e.touch_phase);
            let took = root_swipe
                .update(cx, |view, cx| {
                    view.space_scroll(delta, phase, precise, swipe_width, window, cx)
                })
                .unwrap_or(Took::Passed);
            match took {
                Took::Taken => {
                    cx.stop_propagation();
                    return;
                }
                Took::Idle => return,
                Took::Passed => {}
            }
            let way = SWIPE.with(|s| s.borrow_mut().feed_event(Instant::now(), e));
            let go = way.and_then(|d| space_nav_command(d, true).map(|cmd| (d, cmd)));
            if let Some((direction, cmd)) = go {
                cx.stop_propagation();
                let _ = root_swipe.update(cx, |view, _| view.hint_space_way(way_of(direction)));
                run(&browser_swipe, &root_swipe, cmd, json!({}), window, cx);
            }
        }))
        .children(top)
        .child(new_tab)
        .children(match motion {
            // At rest the pins and the list are the sidebar's own children, with the tabs shown
            // aside (the `spaces` flag is off, so nothing changes Space then): the person's first,
            // the "Agent" heading, then the Agent Space's.
            None => {
                let live = pins
                    .map(IntoElement::into_any_element)
                    .into_iter()
                    .chain(std::iter::once(list));
                match aside {
                    None => live.collect::<Vec<AnyElement>>(),
                    Some(AsidePart {
                        place: AsidePlace::After,
                        heading,
                        rows,
                    }) => live
                        // The list is as tall as its rows (`ListFit::Content`): the heading is
                        // right under the person's tabs, and the spacer keeps the foot down.
                        .chain([
                            heading,
                            rows,
                            div().flex_1().min_h(px(0.)).into_any_element(),
                        ])
                        .collect(),
                    Some(AsidePart {
                        place: AsidePlace::Before,
                        heading,
                        rows,
                    }) => [rows, heading].into_iter().chain(live).collect(),
                }
            }
            Some(layers) => vec![changing(layers, pins, list, usable_width(width))],
        })
        .children(foot)
        .into_any_element()
}

/// The middle of a sidebar that is changing Space: the other Space's tabs and the live ones, side by
/// side, clipped to the sidebar. The other layer is under the live one and has a cover over it
/// that blocks presses (the tabs in it are not the live strip's, so a press on one must do
/// nothing) but not scrolls (the swipe moving the layers is the sidebar's); both are as
/// wide as the sidebar and placed by the pose (fractions of the width).
fn changing(
    layers: Layers,
    pins: Option<Stateful<gpui::Div>>,
    list: AnyElement,
    width: f32,
) -> AnyElement {
    let Layers { pose, other } = layers;
    let at = |fraction: f32| px(fraction * width);
    let other_layer = pose.other.map(|o| {
        div()
            .absolute()
            .top_0()
            .h_full()
            .w(px(width))
            .left(at(o.x))
            .opacity(o.alpha)
            .child(other)
            // Presses stop here; scrolls go on to the sidebar, whose swipe is moving the layers.
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size_full()
                    .block_mouse_except_scroll(),
            )
    });
    div()
        .relative()
        .flex_1()
        .min_h(px(0.))
        .w_full()
        .overflow_hidden()
        .children(other_layer)
        .child(
            div()
                .absolute()
                .top_0()
                .h_full()
                .w(px(width))
                .left(at(pose.live_x))
                .opacity(pose.live_alpha)
                .flex()
                .flex_col()
                .children(pins)
                .child(list),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;
    use emblem_primitives::Millis;

    /// The cover over the other Space's layer (`changing`) blocks presses on its tabs but lets
    /// scrolls through: the sidebar's own `.on_scroll` (the swipe that is moving the Spaces) sits
    /// behind it. With `.occlude()` GPUI's hit test stops at the cover, so while the other layer
    /// was under the pointer the swipe heard nothing: a Fade's 400 ms of silence made the rest of
    /// the same swipe a new one (two changes of Space for one swipe), and Follow let go as soon as
    /// the incoming layer reached the pointer (Windows 11 QA of #73, 0.1.2 RC).
    #[test]
    fn the_other_layers_cover_blocks_presses_but_not_the_swipe() {
        let source = include_str!("sidebar.rs");
        let source = &source[..source.find("#[cfg(test)]").unwrap_or(source.len())];
        let start = source.find("fn changing(").unwrap_or(0);
        let body = &source[start..];
        let body = &body[..body.find("\n}\n").unwrap_or(body.len())];
        assert!(body.contains("fn changing("), "`changing` not found");
        assert!(
            !body.contains(".occlude()"),
            "`changing` covers the other layer with `.occlude()`, which hides scrolls from the swipe"
        );
        assert!(
            body.contains(".block_mouse_except_scroll()"),
            "`changing` must cover the other layer with `.block_mouse_except_scroll()`"
        );
    }

    fn tab_n(n: u64, pinned: bool, private: bool) -> Tab {
        let mut t = Tab::new(TabId(n), Millis(0));
        t.pinned = pinned;
        t.private = private;
        t
    }

    fn strip_of(tabs: Vec<Tab>, selected: Option<u64>) -> Strip {
        Strip {
            tabs,
            selected: selected.map(TabId),
            ..Strip::default()
        }
    }

    /// Six pins (the fifth private: a private pin is a pin too), then four tabs, the third of
    /// them private.
    fn six_pins_four_tabs() -> Strip {
        let mut tabs: Vec<Tab> = (1..=6).map(|n| tab_n(n, true, n == 5)).collect();
        tabs.extend([
            tab_n(7, false, false),
            tab_n(8, false, false),
            tab_n(9, false, true),
            tab_n(10, false, false),
        ]);
        strip_of(tabs, Some(9))
    }

    /// The strip positions of one-tab rows (a pair row is not one).
    fn tabs_of(rows: &[Row]) -> Vec<usize> {
        rows.iter()
            .filter_map(|r| match r {
                Row::Tab(i) => Some(*i),
                Row::Pair { .. } => None,
            })
            .collect()
    }

    /// The tab ids at `positions` of `strip`.
    fn ids(strip: &Strip, positions: &[usize]) -> Vec<u64> {
        positions
            .iter()
            .filter_map(|&i| strip.tabs.get(i))
            .map(|t| t.id.0)
            .collect()
    }

    #[test]
    fn rows_split_pins_from_tabs() {
        let strip = six_pins_four_tabs();
        let got = split(&strip, false);
        // Pins are tiles, four to a row; the last row is what is left.
        assert_eq!(got.pin_rows.len(), 2);
        assert_eq!(ids(&strip, &got.pin_rows[0]), [1, 2, 3, 4]);
        assert_eq!(ids(&strip, &got.pin_rows[1]), [5, 6]);
        // The others are list rows, in the strip's order.
        assert_eq!(ids(&strip, &tabs_of(&got.list)), [7, 8, 9, 10]);
        // Each keeps its place in the whole strip (a drop on it moves a tab there).
        assert_eq!(tabs_of(&got.list), [6, 7, 8, 9]);
        assert_eq!(got.pin_rows[1][0], 4);
        // Exactly four make a full row and no empty row follows; no tab makes no rows.
        let four = strip_of((1..=4).map(|n| tab_n(n, true, false)).collect(), None);
        assert_eq!(split(&four, false).pin_rows.len(), 1);
        assert_eq!(split(&four, false).list, Vec::<Row>::new());
        assert_eq!(split(&Strip::default(), false), Split::default());
        // Without pins there is no tile row.
        let plain = strip_of(
            vec![tab_n(1, false, false), tab_n(2, false, false)],
            Some(1),
        );
        assert!(split(&plain, false).pin_rows.is_empty());
        assert_eq!(ids(&plain, &tabs_of(&split(&plain, false).list)), [1, 2]);
    }

    #[test]
    fn selected_row_index() {
        let mut strip = six_pins_four_tabs();
        // Tab 9 is the third list row: the six pins do not count.
        assert_eq!(selected_index(&strip, false), Some(2));
        strip.selected = Some(TabId(7));
        assert_eq!(selected_index(&strip, false), Some(0));
        strip.selected = Some(TabId(10));
        assert_eq!(selected_index(&strip, false), Some(3));
        // A pin is a tile, not a row.
        strip.selected = Some(TabId(3));
        assert_eq!(selected_index(&strip, false), None);
        // Nothing selected, a tab that is not there, and an empty strip.
        strip.selected = None;
        assert_eq!(selected_index(&strip, false), None);
        strip.selected = Some(TabId(99));
        assert_eq!(selected_index(&strip, false), None);
        assert_eq!(selected_index(&Strip::default(), false), None);
        // It agrees with the split: the row at that index is the selected tab.
        let strip = six_pins_four_tabs();
        let at = selected_index(&strip, false)
            .and_then(|i| split(&strip, false).list.get(i).map(|r| r.first()));
        assert_eq!(
            at.and_then(|i| strip.tabs.get(i)).map(|t| t.id),
            strip.selected
        );
    }

    /// #28: with split view on, a pair is one list row (the live list, and a parked Space's, which
    /// `other_layer` draws from the same `split`), and the selected row counts it once; with the
    /// flag off it is two rows, as before.
    #[test]
    fn a_pair_is_one_row_of_the_list_with_split_view_on() {
        let mut strip = six_pins_four_tabs();
        // Tabs 7 and 8 (positions 6 and 7) are a pair; 10 is selected.
        strip.splits = vec![emblem_domain::tabs::TabPair::new(TabId(7), TabId(8), 500)];
        strip.selected = Some(TabId(10));
        let on = split(&strip, true);
        assert_eq!(
            on.list,
            [Row::Pair { left: 6, right: 7 }, Row::Tab(8), Row::Tab(9)]
        );
        assert_eq!(on.pin_rows, split(&strip, false).pin_rows);
        assert_eq!(selected_index(&strip, true), Some(2));
        assert_eq!(selected_index(&strip, false), Some(3));
        // Either page selected: the pair's row.
        strip.selected = Some(TabId(8));
        assert_eq!(selected_index(&strip, true), Some(0));
        assert_eq!(selected_index(&strip, false), Some(1));
        assert_eq!(tabs_of(&split(&strip, false).list), [6, 7, 8, 9]);
        // The row's drag is one `tab.move` of its left page.
        assert_eq!(
            split_view::drop_command(&strip, TabId(7), Row::Tab(9)),
            Some(("tab.move", json!({ "id": 7, "to": 9 })))
        );
    }

    /// A strip of `n` tabs (every tenth pinned), the one with id `selected` selected.
    fn many(n: u64, selected: u64) -> Strip {
        strip_of(
            (1..=n).map(|k| tab_n(k, k % 10 == 0, false)).collect(),
            Some(selected),
        )
    }

    /// Review Focus 5: the list scrolls to the selected tab when the selection or the number of
    /// tabs changes, and on no other frame (a loading page or a hover redraws the window every few
    /// milliseconds, and must not undo the person's own scrolling).
    #[test]
    fn the_list_scrolls_when_the_selection_or_the_count_changes_and_not_otherwise() {
        let strip = many(500, 7);
        // The first frame scrolls to the selected row (tab 7, the 7th row: no pin before it).
        let (key, first) = scroll_step(None, &strip, false);
        assert_eq!(first, Some(6));
        // A frame where nothing changed scrolls nothing.
        let (again, none) = scroll_step(Some(key), &strip, false);
        assert_eq!((again, none), (key, None));
        // ⌘1 to ⌘9, ⌃Tab and a click select another tab: scroll to it. Tab 495 is the 446th row
        // (49 pins before it are not rows).
        let moved = many(500, 495);
        let (key, row) = scroll_step(Some(again), &moved, false);
        assert_eq!(row, Some(495 - 49 - 1));
        assert_eq!(selected_index(&moved, false), row);
        // A new tab changes the count (and the selection): scroll to it, the last row.
        let mut grown = many(500, 499);
        grown.tabs.push(tab_n(501, false, false));
        grown.selected = Some(TabId(501));
        let (key, row) = scroll_step(Some(key), &grown, false);
        assert_eq!(row, Some(grown.tabs.len() - 50 - 1));
        // The count alone changing (a tab closed elsewhere) scrolls to the still selected tab.
        let mut fewer = grown.clone();
        fewer.tabs.remove(3);
        assert_eq!(
            scroll_step(Some(key), &fewer, false).1,
            selected_index(&fewer, false)
        );
        // A pinned tab is selected: nothing to scroll to, but the key moves on, so the next frame
        // does not scroll either.
        let pinned = many(500, 10);
        let (key, row) = scroll_step(Some(key), &pinned, false);
        assert_eq!(row, None);
        assert_eq!(scroll_step(Some(key), &pinned, false), (key, None));
        // An empty strip has nothing selected.
        assert_eq!(scroll_step(None, &Strip::default(), false).1, None);
    }

    /// Review Focus 5 at 500 tabs: the pure part of the list stays cheap and exact, and every
    /// tab but the pins is one row of one height (so the list can build only the rows in view).
    #[test]
    fn five_hundred_tabs_make_four_hundred_fifty_rows_of_one_height() {
        let strip = many(500, 499);
        let got = split(&strip, false);
        assert_eq!(got.list.len(), 450);
        assert_eq!(got.pin_rows.len(), 13);
        assert_eq!(got.pin_rows.iter().flatten().count(), 50);
        assert_eq!(selected_index(&strip, false), Some(449));
        assert_eq!(ROW_PITCH, SIDE_ROW_H + ROW_GAP);
    }

    /// A helper, not a check: writes a session of `EMBLEM_SEED_TABS` tabs (default 500, every tenth
    /// pinned, the `EMBLEM_SEED_SELECTED`th selected, default the first) into the test world named
    /// by `EMBLEM_SEED_WORLD`, the way a person's quit would (each tab's `TabOpened` and the last
    /// `TabSelected` through `Persisted::from_event`), so a window run of that world restores
    /// them as sleeping records: the realistic 500 tabs. The script socket cannot do this: it caps
    /// the tabs a script opens at 64. Run it before the app, with the world not running:
    /// `EMBLEM_SEED_WORLD=t3cint500 cargo test -p emblem seed_a_world_with_many_tabs -- --ignored`.
    #[test]
    #[ignore = "a helper: seeds the test world named by EMBLEM_SEED_WORLD"]
    fn seed_a_world_with_many_tabs() {
        use emblem_domain::Event;
        use emblem_primitives::{SiteUrl, World};
        use emblem_store::{Persisted, Store, profile_dir};
        let Ok(name) = std::env::var("EMBLEM_SEED_WORLD") else {
            return;
        };
        let number = |key: &str, default: u64| {
            std::env::var(key)
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(default)
        };
        let (count, selected) = (
            number("EMBLEM_SEED_TABS", 500),
            number("EMBLEM_SEED_SELECTED", 1),
        );
        let world = World::parse(&name).unwrap();
        let dir = profile_dir(&crate::wiring::home().unwrap(), &world);
        // Not the debug build's own world, and not a world that already holds a store (unless
        // `EMBLEM_SEED_REPLACE=1` says to replace its session).
        assert!(name != "dev", "the world `dev` is not seeded");
        assert!(
            !dir.join("emblem.redb").exists() || std::env::var("EMBLEM_SEED_REPLACE").is_ok(),
            "{name} already has a store: EMBLEM_SEED_REPLACE=1 replaces its session"
        );
        std::fs::create_dir_all(&dir).unwrap();
        let store = Store::open(&dir).unwrap();
        let mut state = BrowserState::default();
        let mut last = None;
        let mut apply = |state: &mut BrowserState, event: Event| {
            state.apply(&event);
            if let Some(p) = Persisted::from_event(&event, state) {
                last = Some(p);
            }
        };
        for k in 1..=count {
            let id = state.ids.next_tab();
            let mut t = Tab::new(id, Millis(0));
            t.url = Some(SiteUrl::parse(&format!("https://site{k}.example/")).unwrap());
            t.title = format!("Tab {k}");
            t.pinned = k % 10 == 0;
            apply(&mut state, Event::TabOpened(t));
            if k == selected {
                apply(&mut state, Event::TabSelected { id, at: Millis(0) });
            }
        }
        let record = last.unwrap();
        store.write(|tx| tx.put(&record)).unwrap();
    }

    /// L1: a selected pin in a row of the pin block that is out of view is scrolled to, once.
    #[test]
    fn a_selected_pin_in_a_hidden_row_is_scrolled_to_once() {
        // Pins are tabs 10, 20, ... 500: 50 of them, four to a row.
        let strip = many(500, 130);
        // Tab 130 is the 13th pin: row 3 (the fourth row, hidden under the three that show).
        assert_eq!(pin_row_to_scroll(None, &strip), Some(3));
        let (key, _) = scroll_step(None, &strip, false);
        assert_eq!(pin_row_to_scroll(Some(key), &strip), None);
        // A pin in the first row, or a tab that is not a pin: nothing past row 0 / no row.
        assert_eq!(pin_row_to_scroll(None, &many(500, 20)), Some(0));
        assert_eq!(pin_row_to_scroll(None, &many(500, 7)), None);
        assert_eq!(pin_row_to_scroll(None, &Strip::default()), None);
    }

    /// L5: however many pins there are, the pin block takes three rows at most.
    #[test]
    fn the_pin_block_is_three_rows_at_most() {
        assert_eq!(PINS_MAX_H, 3. * PIN_H + 2. * 6. + 8.);
        let pins = strip_of((1..=100).map(|n| tab_n(n, true, false)).collect(), Some(1));
        assert_eq!(split(&pins, false).pin_rows.len(), 25);
    }

    /// L1: the top row's size comes from the plan: the lights' room when they are there, the row of
    /// buttons alone when they are not (full screen).
    #[test]
    fn the_top_row_is_sized_by_the_lights_room() {
        let room = Rect {
            x: 0.,
            y: 0.,
            w: 78.,
            h: 38.,
        };
        assert_eq!(traffic_row_size(Some(room)), (78., 38.));
        assert_eq!(traffic_row_size(None), (0., TOP_ROW_H));
        // A room smaller than the buttons' own row does not squash them.
        let small = Rect { h: 10., ..room };
        assert_eq!(traffic_row_size(Some(small)).1, TOP_ROW_H);
        // The plan's own: full screen has no room, a window has.
        use crate::ui::layout::{Input, plan};
        let input = |full_screen| Input {
            window: (1200., 800.),
            left: true,
            folded: false,
            full_screen,
            sidebar_w: 240.,
            split: None,
        };
        assert_eq!(
            traffic_row_size(plan(input(false)).traffic_room),
            (78., 38.)
        );
        assert_eq!(
            traffic_row_size(plan(input(true)).traffic_room),
            (0., TOP_ROW_H)
        );
    }

    /// The list's item and the pin block do not depend on the foot, and the sidebar leaves it its
    /// own height: whatever the foot is, the list is `flex_1` above it and these stay.
    #[test]
    fn the_list_maths_do_not_depend_on_the_foot() {
        assert_eq!(ROW_PITCH, SIDE_ROW_H + ROW_GAP);
        assert_eq!(PINS_MAX_H, 3. * PIN_H + 2. * 6. + 8.);
        let source = include_str!("sidebar.rs");
        let body = &source[source.find("pub fn sidebar(").unwrap()..];
        let body = &body[..body.find("#[cfg(test)]").unwrap()];
        assert!(!body.contains("FOOT_H"), "sidebar() sizes the foot itself");
    }

    /// P6 review L13: the list's item is the row and its gap, in the code that builds it and not only
    /// in the constants: `rows()` makes each item `ROW_PITCH` high with `ROW_GAP` under the row, and
    /// the row is `SIDE_ROW_H` (the `uniform_list` scrolls and positions by the item's height, so a
    /// different number in one place would draw the rows off their cells). `ROW_PITCH` is pinned.
    #[test]
    fn the_list_item_is_built_from_the_row_pitch_and_the_row_gap() {
        assert_eq!(ROW_PITCH, 38.);
        assert_eq!((SIDE_ROW_H, ROW_GAP), (36., 2.));
        assert_eq!(ROW_PITCH, SIDE_ROW_H + ROW_GAP);
        let source = include_str!("sidebar.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let rows = &production[production.find("fn list_row(").unwrap()..];
        let rows: String = rows[..rows.find("/// The \"+ New Tab\" row").unwrap()]
            .split_whitespace()
            .collect();
        assert!(rows.contains(".h(px(ROW_PITCH))"), "{rows}");
        assert!(rows.contains(".pb(px(ROW_GAP))"), "{rows}");
        assert!(rows.contains("look:Look::Side"), "{rows}");
        // (The row itself is `Look::Side`'s height: `tab_row` pins it with `SIDE_ROW_H`.)
    }

    /// Source: the sidebar's parts come in the order the owner's reference shows: the top row, the
    /// "+ New Tab" row, the pinned tiles, the tab list, the foot. There is no address field and
    /// no back, forward or reload in it.
    #[test]
    fn the_new_tab_row_is_first_under_the_top_row_and_the_field_is_gone() {
        let source = include_str!("sidebar.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let body = &production[production.find(".id(\"sidebar\")").unwrap()..];
        let order: Vec<usize> = [
            ".children(top)",
            ".child(new_tab)",
            // The pins, then the list, are in the match (at rest) or in the changing middle.
            ".children(match motion {",
            ".children(foot)",
        ]
        .iter()
        .map(|part| body.find(part).unwrap_or_else(|| panic!("{part}")))
        .collect();
        assert!(order.windows(2).all(|w| w[0] < w[1]), "{order:?}");
        // While the sidebar changes Space the pins still come before the list.
        let changing = &production[production.find("fn changing(").unwrap()..];
        assert!(changing.find(".children(pins)").unwrap() < changing.find(".child(list)").unwrap());
        assert!(
            !production.contains("nav_buttons"),
            "back, forward, reload are the toolbar's"
        );
        assert!(
            !production.contains("field: AnyElement"),
            "the field is the toolbar's"
        );
    }

    /// A profile with the flag off: Personal (current) with a pin and two tabs, Work with one tab,
    /// and the Agent Space ("Agent", space 3) with a pin and two tabs. Run through the real engine,
    /// so the click below is what the window's click does.
    fn agent_aside_engine() -> (
        emblem_engine::Engine,
        emblem_testkit::FakeWeb,
        emblem_testkit::FakeHost,
    ) {
        use emblem_domain::{Space, Spaces};
        use emblem_primitives::SpaceId;
        let space = |id: u64, name: &str, icon: &str, agent: bool| Space {
            id: SpaceId::from_raw(id),
            name: name.to_owned(),
            icon: icon.to_owned(),
            shares_sign_ins: !agent,
            agent,
            accent: 0,
            new_tab: None,
        };
        let state = BrowserState {
            spaces: Spaces::from_parts(
                vec![
                    space(1, "Personal", "\u{1F3E0}", false),
                    space(2, "Work", "\u{1F4BC}", false),
                    space(3, "Agent", "\u{1F916}", true),
                ],
                SpaceId::FIRST,
            ),
            ..BrowserState::default()
        };
        let mut engine = emblem_engine::Engine::new(
            emblem_engine::Registry::build(emblem_engine::cmds::all()).unwrap(),
            state,
            std::sync::Arc::new(emblem_testkit::FakeClock::new(0)),
        );
        let (mut web, mut host) = (
            emblem_testkit::FakeWeb::new(),
            emblem_testkit::FakeHost::new(),
        );
        let tabs = |urls: &[(&str, bool)]| -> Vec<serde_json::Value> {
            urls.iter()
                .map(|(u, pinned)| json!({ "url": format!("https://{u}/"), "title": u, "pinned": pinned }))
                .collect()
        };
        let doc = json!({
            "version": 1,
            "tabs": tabs(&[("p.test", true), ("a.test", false), ("b.test", false)]),
            "selected": 1,
            "current_space": 1,
            "spaces": [
                { "id": 2, "tabs": tabs(&[("w.test", false)]), "selected": 0 },
                { "id": 3, "tabs": tabs(&[("agpin.test", true), ("ag1.test", false), ("ag2.test", false)]), "selected": 2 },
            ],
        });
        engine
            .execute(
                "session.restore",
                json!({ "doc": doc }),
                emblem_engine::Call::internal(),
                &mut web,
                &mut host,
            )
            .unwrap();
        (engine, web, host)
    }

    fn hosts_of(state: &BrowserState, ids: &[TabId]) -> Vec<String> {
        ids.iter()
            .filter_map(|id| state.find_tab(*id))
            .map(|t| t.host().unwrap_or("blank").to_owned())
            .collect()
    }

    /// MCP 3e follow-up: with the `spaces` flag off the sidebar shows the Agent Space's tabs after
    /// the person's, under "Agent" (its icon and name), in their strip's order (its pin too).
    /// A click on one shows it (the engine enters the Agent Space with that tab on screen); the
    /// person's tabs are then the ones aside, before the heading, and a click on one goes back.
    /// Never another space; nothing aside with the flag on, nor with an Agent Space with no tab.
    #[test]
    fn with_spaces_off_the_agent_spaces_tabs_show_after_the_persons() {
        use emblem_primitives::SpaceId;
        let (mut engine, mut web, mut host) = agent_aside_engine();
        let st = engine.snapshot();
        assert!(!st.settings.flags.spaces);
        let a = aside(st).expect("the Agent Space's tabs are shown");
        assert_eq!(a.space, SpaceId::from_raw(3));
        assert_eq!(a.heading, "Agent");
        assert!(a.marked, "the agent's mark is before it");
        assert_eq!(a.place, AsidePlace::After);
        assert_eq!(
            hosts_of(st, &a.tabs),
            ["agpin.test", "ag1.test", "ag2.test"]
        );
        // The person's own rows are the current strip's, as ever: Work's tab is nowhere.
        assert!(!hosts_of(st, &a.tabs).contains(&"w.test".to_owned()));

        // The click on ag1 (what the row's left click runs: `tab.select` from the window).
        let ag1 = a.tabs[1];
        engine
            .execute(
                "tab.select",
                json!({ "id": ag1.0 }),
                emblem_engine::Call::ui(),
                &mut web,
                &mut host,
            )
            .unwrap();
        let st = engine.snapshot();
        assert_eq!(st.spaces.current(), SpaceId::from_raw(3));
        assert_eq!(st.strip.selected, Some(ag1));
        assert!(!st.settings.flags.spaces, "Spaces stays off");
        let a = aside(st).expect("the person's tabs are shown");
        assert_eq!(a.space, SpaceId::FIRST);
        assert_eq!(a.place, AsidePlace::Before);
        assert_eq!(
            a.heading, "Agent",
            "the heading stays over the agent's tabs"
        );
        assert_eq!(hosts_of(st, &a.tabs), ["p.test", "a.test", "b.test"]);

        // Back to the person's tab.
        let b = a.tabs[2];
        engine
            .execute(
                "tab.select",
                json!({ "id": b.0 }),
                emblem_engine::Call::ui(),
                &mut web,
                &mut host,
            )
            .unwrap();
        let st = engine.snapshot();
        assert_eq!(st.spaces.current(), SpaceId::FIRST);
        assert_eq!(st.strip.selected, Some(b));
        assert_eq!(aside(st).map(|a| a.place), Some(AsidePlace::After));

        // The flag on: the Agent Space is a space with its dot, nothing aside.
        let mut on = st.clone();
        on.settings.flags.spaces = true;
        assert_eq!(aside(&on), None);
        // The agent's tabs all closed (the × on each row): nothing aside.
        for id in aside(st).unwrap().tabs {
            engine
                .execute(
                    "tab.close",
                    json!({ "id": id.0 }),
                    emblem_engine::Call::ui(),
                    &mut web,
                    &mut host,
                )
                .unwrap();
        }
        let st = engine.snapshot();
        assert_eq!(st.spaces.current(), SpaceId::FIRST);
        assert_eq!(aside(st), None);
    }

    /// Owner's hand test: "Agent" moved. In the person's space it sat at the bottom of the
    /// sidebar (the list took all the height), in the Agent Space right under the person's tabs.
    /// Now it is directly under the person's tabs in both views: with the agent's tabs after the
    /// list, the list is as tall as its rows (shrinking and scrolling when they don't fit), and a
    /// spacer after the agent's tabs keeps the foot at the bottom.
    #[test]
    fn the_agent_heading_is_right_under_the_persons_tabs_in_both_views() {
        assert_eq!(list_fit(Some(AsidePlace::After)), ListFit::Content);
        // Before: the person's tabs are the fixed block on top, the heading under them, and the
        // live (Agent) list fills what is left; with nothing aside, the list fills as ever.
        assert_eq!(list_fit(Some(AsidePlace::Before)), ListFit::Fill);
        assert_eq!(list_fit(None), ListFit::Fill);
        assert_eq!(list_content_height(0), LIST_PAD_T);
        assert_eq!(list_content_height(3), LIST_PAD_T + 3. * ROW_PITCH);
        assert_eq!(
            list_content_height(usize::MAX),
            LIST_PAD_T + f32::from(u16::MAX) * ROW_PITCH
        );
        let source = include_str!("sidebar.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let rows_fn = &production[production.find("fn rows(").unwrap()..];
        let rows_fn = &rows_fn[..rows_fn.find("\n}\n").unwrap()];
        assert!(
            rows_fn.contains("ListFit::Fill => list.flex_1()"),
            "{rows_fn}"
        );
        let squashed: String = rows_fn.split_whitespace().collect();
        assert!(
            squashed.contains(
                "ListFit::Content=>list.flex_none().flex_shrink(1.).h(px(list_content_height(count))),"
            ),
            "{rows_fn}"
        );
        assert!(
            !rows_fn.contains("    .flex_1()\n"),
            "the list fills only as `ListFit::Fill`"
        );
        // The parts lay the list out by where the aside tabs go.
        assert!(production.contains("let fit = list_fit(shown_aside.as_ref().map(|a| a.place));"));
        assert!(production.contains("list: rows(list, fit, theme"));
    }

    /// The tabs shown aside are drawn below the list (the agent's) or above it (the person's,
    /// with the heading between), never inside the live list's maths; their rows are never dragged
    /// nor dropped on (`Place::aside`: `index` is a position in their own strip), in the sidebar
    /// and in the top strip.
    #[test]
    fn aside_rows_sit_around_the_list_and_never_drag() {
        let source = include_str!("sidebar.rs");
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        let squashed: String = production.split_whitespace().collect();
        // After the list: the heading, the agent's tabs, then the spacer that keeps the foot down.
        assert!(
            squashed.contains(
                ".chain([heading,rows,div().flex_1().min_h(px(0.)).into_any_element(),])"
            )
        );
        assert!(production.contains("}) => [rows, heading].into_iter().chain(live).collect(),"));
        let part = &production[production.find("fn aside_part(").unwrap()..];
        let part = &part[..part.find("\n}\n").unwrap()];
        assert!(part.contains("aside: true,"), "{part}");
        assert!(!part.contains("aside: false"), "{part}");
        let row = include_str!("tab_row.rs");
        let row = &row[..row.find("#[cfg(test)]").unwrap()];
        // The drag, the drop and the drop zones are all behind `!aside`.
        assert!(row.contains(".when(!aside, |d| {\n            d.drag_over::<DraggedTab>("));
        assert!(row.contains(".when(!aside, |d| {\n            // The drag's closure"));
        assert!(row.contains("let split_drop = split_drop && !aside;"));
        let strip = &row[row.find("pub fn tab_row(").unwrap()..];
        let strip = &strip[..strip.find("\n}\n").unwrap()];
        assert!(strip.contains("aside: true,"), "the top strip's aside tabs");
        assert!(
            strip.contains(".children(before)\n        .children(tabs)\n        .children(after)")
        );
    }

    /// The top row shows the current space's name with the `spaces` flag on, and nothing with it
    /// off (and nothing for a name that is empty).
    #[test]
    fn the_top_row_names_the_space_only_with_the_flag_on() {
        let mut state = BrowserState::default();
        // Off by default (R6): the one implicit space has no name to show.
        assert!(!state.settings.flags.spaces);
        assert_eq!(top_label(&state), None);
        state.settings.flags.spaces = true;
        assert_eq!(top_label(&state), Some("Personal"));
        // The current space's name follows the current space.
        let mut list = state.spaces.list().to_vec();
        let mut second = list[0].clone();
        second.id = emblem_primitives::SpaceId::from_raw(2);
        second.name = "KJSC".to_owned();
        list.push(second);
        state.spaces =
            emblem_domain::Spaces::from_parts(list, emblem_primitives::SpaceId::from_raw(2));
        assert_eq!(top_label(&state), Some("KJSC"));
    }

    /// P6 tuning, item 1: the sidebar's vertical rhythm is the reference's. Measured on the owner's
    /// screenshot (about 1.4 px per point, the lights' 32 px pitch against the 22.8 pt of ours):
    /// the lights' centre 36 px under the window's top, the "+ New Tab" row's 107 px, the first tab's
    /// 163 px, and the selected pill 52 px (37 pt) tall. The sidebar keeps the lights where they
    /// are (`TRAFFIC_ROW_H / 2` under the top), so the rows are compared by their distance from them.
    #[test]
    fn the_rhythm_under_the_lights_is_the_references() {
        use crate::ui::layout::TRAFFIC_ROW_H;
        const PX_PER_PT: f32 = 1.4;
        let (lights, new_tab, first, pill) = (
            36. / PX_PER_PT,
            107. / PX_PER_PT,
            163. / PX_PER_PT,
            52. / PX_PER_PT,
        );
        let ours_lights = TRAFFIC_ROW_H / 2.;
        let ours_new_tab = TRAFFIC_ROW_H + NEW_TAB_PAD_T + SIDE_ROW_H / 2.;
        let ours_first = TRAFFIC_ROW_H + NEW_TAB_PAD_T + SIDE_ROW_H + LIST_PAD_T + SIDE_ROW_H / 2.;
        // 36 points a row (the pill is 37 in the picture, its antialiased edge included).
        assert_eq!(SIDE_ROW_H, 36.);
        assert!((SIDE_ROW_H - pill).abs() < 1.5, "{pill}");
        // The "+ New Tab" row's centre under the lights': 51 against 50.7.
        assert!(
            ((ours_new_tab - ours_lights) - (new_tab - lights)).abs() < 1.,
            "{} against {}",
            ours_new_tab - ours_lights,
            new_tab - lights
        );
        // The first tab's centre under the "+ New Tab" row's: 40 against 40.
        assert!(
            ((ours_first - ours_new_tab) - (first - new_tab)).abs() < 1.,
            "{} against {}",
            ours_first - ours_new_tab,
            first - new_tab
        );
        // The list's own step: a row and the gap under it.
        assert_eq!(ROW_PITCH, 38.);
        // The two rows are one block: the "+ New Tab" row's own box is the padding and the row.
        assert_eq!(NEW_TAB_PAD_T + SIDE_ROW_H, 50.);
    }

    /// The same, sideways: the pill is about 6 points from the sidebar's edges and the icon's centre
    /// 22 points, the title 37, from the sidebar's left edge (the picture's 31 px and 52 px at 1.4).
    #[test]
    fn the_rows_sit_in_the_sidebar_as_the_references_do() {
        const PX_PER_PT: f32 = 1.4;
        let tile = crate::ui::tab_row::tile_size(Look::Side, false);
        // The ring's point and the padding make 8 from the pill's edge to the icon.
        let icon_left = LIST_INSET_X + 1. + SIDE_PAD_X;
        assert!((LIST_INSET_X - 8. / PX_PER_PT).abs() < 1., "{LIST_INSET_X}");
        assert!((icon_left + tile / 2. - 31. / PX_PER_PT).abs() < 1.);
        assert!((icon_left + tile + CONTENT_GAP - 52. / PX_PER_PT).abs() < 1.5);
        // The "+ New Tab" row lays its plus and its label out the same way.
        let source = include_str!("sidebar.rs");
        let row = &source[source.find("fn new_tab_row(").unwrap()..];
        let row = &row[..row.find("/// How a sidebar sits").unwrap()];
        assert!(row.contains(".px(px(SIDE_PAD_X + 1.))"), "{row}");
        assert!(row.contains(".gap(px(CONTENT_GAP))"), "{row}");
        assert!(row.contains(".size(px(16.))"), "{row}");
        // The rows, the pins and the new-tab row share the one inset.
        let production = &source[..source.find("#[cfg(test)]").unwrap()];
        // (Two more are the other Space's layer, which is drawn to match: `other_layer`; one more
        // the block of tabs shown aside with the flag off: `aside_part`.)
        assert_eq!(production.matches(".px(px(LIST_INSET_X))").count(), 6);
    }

    #[test]
    fn the_width_is_always_one_the_layout_can_use() {
        // What no number gets is the default width, not a width of its own.
        assert_eq!(FALLBACK_WIDTH, SIDEBAR_W);
        assert_eq!(FALLBACK_WIDTH, 200.);
        assert_eq!(usable_width(240.), 240.);
        assert_eq!(usable_width(f32::NAN), FALLBACK_WIDTH);
        assert_eq!(usable_width(f32::INFINITY), FALLBACK_WIDTH);
        assert_eq!(usable_width(f32::NEG_INFINITY), FALLBACK_WIDTH);
        assert_eq!(usable_width(0.), 1.);
        assert_eq!(usable_width(-30.), 1.);
    }

    #[test]
    fn mouse_navigate_buttons_switch_spaces_only_when_spaces_flag_is_on() {
        assert_eq!(space_nav_command(NavigationDirection::Back, false), None);
        assert_eq!(space_nav_command(NavigationDirection::Forward, false), None);
        assert_eq!(
            space_nav_command(NavigationDirection::Back, true),
            Some("space.prev")
        );
        assert_eq!(
            space_nav_command(NavigationDirection::Forward, true),
            Some("space.next")
        );
    }

    /// A swipe sideways on the sidebar changes the Space once: the content moving right is the
    /// Space before, left the Space after; a vertical scroll, a short swipe and a swipe's momentum
    /// do nothing (or nothing more).
    #[test]
    fn a_sideways_swipe_changes_the_space_once() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        // Fingers right, in steps: nothing until 60 points, then Back (the Space before), once.
        let mut s = Swipe::default();
        assert_eq!(s.feed(at(0), 20., 0., true), None);
        assert_eq!(s.feed(at(16), 20., 1., false), None);
        assert_eq!(
            s.feed(at(32), 25., 0., false),
            Some(NavigationDirection::Back)
        );
        // The momentum that goes on after the fingers lift is the same swipe.
        for i in 3..40 {
            assert_eq!(s.feed(at(i * 16), 30., 0., false), None, "event {i}");
        }
        // A gap ends it; the next swipe, leftwards, goes Forward.
        let later = 40 * 16 + 400;
        assert_eq!(
            s.feed(at(later), -70., 0., true),
            Some(NavigationDirection::Forward)
        );

        // Too short, and too sloped, do nothing.
        let mut s = Swipe::default();
        assert_eq!(s.feed(at(0), 40., 0., true), None);
        assert_eq!(s.feed(at(16), 15., 0., false), None);
        let mut s = Swipe::default();
        assert_eq!(s.feed(at(0), 70., 50., true), None);
        // A vertical scroll is spent and never turns into a Space change, even if it drifts.
        let mut s = Swipe::default();
        assert_eq!(s.feed(at(0), 5., 80., true), None);
        assert_eq!(s.feed(at(16), 200., 0., false), None);
        // A mouse's horizontal wheel: two notches.
        let mut s = Swipe::default();
        assert_eq!(s.feed(at(0), 30., 0., false), None);
        assert_eq!(
            s.feed(at(20), 30., 0., false),
            Some(NavigationDirection::Back)
        );
    }

    /// D-01, B-05: sidebar top-row metrics distinguish macOS traffic lights (38 pt + 14 pt pad),
    /// macOS full screen (33 pt + 14 pt pad), and Windows App Menu header (36 pt + 6 pt pad). The
    /// Mac's numbers do not depend on whether the top row holds the header button.
    #[test]
    fn sidebar_top_row_metrics_cover_mac_fullscreen_and_windows_header() {
        let mac_room = Some(Rect {
            x: 0.,
            y: 0.,
            w: 78.,
            h: 38.,
        });
        assert_eq!(top_row_metrics(Chrome::Mac, mac_room), (78., 38., 14.));
        assert_eq!(top_row_metrics(Chrome::Mac, None), (0., TOP_ROW_H, 14.));
        assert_eq!(top_row_metrics(Chrome::Windows, None), (0., 36., 6.));
        assert_eq!(top_row_metrics(Chrome::Windows, mac_room), (0., 36., 6.));
    }
}
